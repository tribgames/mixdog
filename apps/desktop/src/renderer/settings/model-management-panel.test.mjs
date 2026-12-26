import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body><main></main></body></html>',
  expose: ['HTMLElement', 'HTMLInputElement', 'Event', 'MouseEvent', 'Node', 'Element'],
});
test.after(restore);
const { createRoot } = await import('react-dom/client');
const { ModelManagementPanel } = await import('./model-management-panel.tsx');
const { readModelManagementCatalog } = await import('../model-catalog-cache.ts');
const { requestModelManagementProvider } = await import('../model-visibility.ts');

const REQUEST_REFUSED = { kind: 'invalid_request', code: '', status: 0, retryAfterMs: null, resetAt: null };
const SIGNED_OUT = { kind: 'auth', code: '', status: 401, retryAfterMs: null, resetAt: null };

const option = (provider, model, extra = {}) => ({
  provider,
  model,
  display: model,
  effortOptions: [],
  fastCapable: false,
  fastPreferred: false,
  ...extra,
});

const data = {
  providerSetup: {
    oauth: [
      { id: 'openai-oauth', name: 'OpenAI', group: 'oauth', authenticated: true },
      { id: 'anthropic-oauth', name: 'Anthropic', group: 'oauth', authenticated: false },
    ],
    api: [],
    local: [],
  },
  models: [
    option('openai-oauth', 'gpt-5.5'),
    option('openai-oauth', 'gpt-5.4', { savedHidden: true }),
    option('anthropic-oauth', 'claude-opus-5'),
  ],
  __loadedSections: ['providerSetup', 'models'],
};

async function mount(t, run) {
  const root = createRoot(document.querySelector('main'));
  t.after(async () => {
    await act(async () => root.unmount());
  });
  await act(async () =>
    root.render(
      React.createElement(ModelManagementPanel, {
        api: {},
        data,
        snapshot: { provider: 'openai-oauth', model: 'gpt-5.5' },
        pending: '',
        run,
        confirm: () => {},
      })
    )
  );
}

const card = () => document.querySelector('.mx-dialog-card');
const button = (label, scope = document) =>
  [...scope.querySelectorAll('button')].find((node) => node.textContent === label);
const checkbox = (model) => card().querySelector(`[data-model-row="${model}"] input[type="checkbox"]`);
const click = (node) => act(async () => node.click());

test('only connected providers are listed, with their shown count', async (t) => {
  await mount(t, async () => undefined);
  const rows = [...document.querySelectorAll('[data-model-provider]')];
  assert.deepEqual(
    rows.map((row) => row.dataset.modelProvider),
    ['openai-oauth']
  );
  assert.match(rows[0].textContent, /OAuth/);
  assert.match(rows[0].textContent, /1 \/ 2 shown/);
});

test('Cancel and X discard the pending edits; nothing is saved', async (t) => {
  const calls = [];
  await mount(t, async (...args) => calls.push(args));
  await click(document.querySelector('[data-model-provider="openai-oauth"]'));
  assert.equal(button('Save', card()).disabled, true);
  assert.equal(card().textContent.includes('changed'), false);
  assert.match(card().querySelector('[data-model-row="gpt-5.5"]').textContent, /In use/);
  await click(checkbox('gpt-5.5'));
  assert.equal(checkbox('gpt-5.5').checked, false);
  assert.match(card().textContent, /1 changed/);
  assert.equal(button('Save', card()).disabled, false);
  await click(button('Cancel', card()));
  assert.equal(card(), null);
  await click(document.querySelector('[data-model-provider="openai-oauth"]'));
  assert.equal(checkbox('gpt-5.5').checked, true);
  await click(card().querySelector('[data-model-row="gpt-5.5"] button[aria-pressed]'));
  await click(card().querySelector('[data-settings-nested-close]'));
  assert.equal(card(), null);
  assert.deepEqual(calls, []);
});

test('Save sends every changed model at once and closes the card', async (t) => {
  const calls = [];
  await mount(t, async (...args) => calls.push(args));
  await click(document.querySelector('[data-model-provider="openai-oauth"]'));
  await click(checkbox('gpt-5.4'));
  await click(card().querySelector('[data-model-row="gpt-5.5"] button[aria-pressed]'));
  assert.match(card().textContent, /2 changed/);
  await click(button('Save', card()));
  assert.equal(calls.length, 1);
  assert.deepEqual(calls[0].slice(0, 2), [
    'setModelPreferences',
    [
      'openai-oauth',
      [
        { model: 'gpt-5.5', favorite: true },
        { model: 'gpt-5.4', hidden: false },
      ],
    ],
  ]);
  assert.equal(card(), null);
});

test('bulk select applies to the current filter only', async (t) => {
  const calls = [];
  await mount(t, async (...args) => calls.push(args));
  await click(document.querySelector('[data-model-provider="openai-oauth"]'));
  const filter = card().querySelector('.model-mgmt-tools-top [role="combobox"][aria-label="Filter"]');
  const pickFilter = async (label) => {
    await click(filter);
    const menu = document.getElementById(filter.getAttribute('aria-controls'));
    assert.deepEqual(
      [...menu.querySelectorAll('[role="option"]')].map((option) => option.textContent),
      ['All', 'Shown', 'Hidden', 'In use']
    );
    await click([...menu.querySelectorAll('[role="option"]')].find((option) => option.textContent === label));
  };
  assert.equal(filter.textContent, 'All');
  await pickFilter('Hidden');
  assert.equal(filter.textContent, 'Hidden');
  assert.deepEqual(
    [...card().querySelectorAll('[data-model-row]')].map((row) => row.dataset.modelRow),
    ['gpt-5.4']
  );
  await click(button('Select all', card()));
  await pickFilter('All');
  assert.equal(checkbox('gpt-5.4').checked, true);
  assert.equal(checkbox('gpt-5.5').checked, true);
  assert.match(card().textContent, /1 changed/);
});

async function mountLive(t, initial, api = {}) {
  const root = createRoot(document.querySelector('main'));
  t.after(async () => {
    await act(async () => root.unmount());
  });
  const render = (next) =>
    act(async () =>
      root.render(
        next
          ? React.createElement(ModelManagementPanel, {
              api,
              data: next,
              snapshot: { provider: 'openai-oauth', model: 'gpt-5.5' },
              pending: '',
              run: async () => undefined,
              confirm: () => {},
            })
          : null
      )
    );
  await render(initial);
  return render;
}
const providerIds = () =>
  [...document.querySelectorAll('[data-model-provider]')].map((row) => row.dataset.modelProvider);

test('opening a hidden custom model shows its saved favorite even outside the live catalog', async (t) => {
  await mountLive(t, {
    ...data,
    providerSetup: {
      api: [
        {
          id: 'custom-team',
          name: 'Team',
          custom: true,
          authenticated: true,
          modelOverrides: { 'family/model': { hidden: true } },
          hiddenFavoriteModels: ['family/model'],
        },
      ],
    },
    models: [],
  });
  await click(document.querySelector('[data-model-provider="custom-team"]'));
  const star = card().querySelector('[data-model-row="family/model"] button[aria-pressed]');
  assert.equal(star.getAttribute('aria-pressed'), 'true');
  assert.equal(button('Save', card()).disabled, true);
  await click(star);
  assert.equal(button('Save', card()).disabled, false);
});

test('a reload keeps the listed providers; only a cold open shows the delayed placeholder', async (t) => {
  const render = await mountLive(t, { __loadedSections: [] });
  const placeholder = () => document.querySelector('.settings-panel-placeholder');
  assert.ok(placeholder(), 'nothing loaded yet: the placeholder holds the page');
  assert.ok(placeholder().querySelector('.mx-loading-delayed'), 'its line waits out the loader delay');
  await render(data);
  assert.deepEqual(providerIds(), ['openai-oauth']);
  await render({ __loadedSections: [] });
  assert.equal(placeholder(), null, 'a reload never swaps the list for the placeholder');
  assert.deepEqual(providerIds(), ['openai-oauth']);
});

test('an open card keeps its edits through catalog updates and a missing provider', async (t) => {
  const render = await mountLive(t, data);
  await click(document.querySelector('[data-model-provider="openai-oauth"]'));
  await click(checkbox('gpt-5.4'));
  assert.match(card().textContent, /1 changed/);
  // New catalog with an extra model: rows update in place, the edit stays.
  await render({ ...data, models: [...data.models, option('openai-oauth', 'gpt-5.6')] });
  assert.ok(card());
  assert.equal(checkbox('gpt-5.4').checked, true);
  assert.ok(card().querySelector('[data-model-row="gpt-5.6"]'));
  // Data reloading (sections not loaded) and the provider missing from setup.
  await render({ __loadedSections: [] });
  assert.ok(card());
  await render({ ...data, providerSetup: { oauth: [], api: [], local: [] }, models: [] });
  assert.ok(card());
  assert.equal(checkbox('gpt-5.4').checked, true);
  assert.match(card().textContent, /Not connected/);
  assert.match(card().textContent, /1 changed/);
});

test('an incomplete catalog keeps rows and drafts until that provider actually returns an empty list', async (t) => {
  let reply;
  const api = { invokeCapability: async () => ({ value: reply }) };
  const read = (models, completeProviders, failedProviders = {}) => {
    reply = { models: models.map(({ model: id, ...row }) => ({ id, ...row })), completeProviders, failedProviders };
    return act(async () => {
      await readModelManagementCatalog(api, true);
    });
  };
  const setup = {
    ...data.providerSetup,
    oauth: data.providerSetup.oauth.map((provider) => ({ ...provider, authenticated: true })),
  };
  const settings = { providerSetup: setup };
  const render = await mountLive(t, settings, api);
  await read(data.models, ['openai-oauth', 'anthropic-oauth']);
  const provider = () => document.querySelector('[data-model-provider="openai-oauth"]');
  await click(provider());
  await click(checkbox('gpt-5.4'));
  await read([option('openai-oauth', 'gpt-5.6')], []);
  assert.ok(checkbox('gpt-5.6'));
  assert.equal(checkbox('gpt-5.4').checked, true);
  assert.match(card().textContent, /1 changed/);
  await read([], [], { 'openai-oauth': { message: 'The organization enables no model.', errorKind: REQUEST_REFUSED } });
  assert.match(provider().textContent, /2 \/ 3 shown/);
  // A reason the app has no words for is headed by what failed; its own text is behind Show details.
  assert.match(provider().textContent, /Couldn't load models/, 'the reason read with the rows');
  const notice = card().querySelector('.error-notice');
  await click(notice.querySelector('[aria-expanded]'));
  assert.match(notice.querySelector('.error-notice-details').textContent, /The organization enables no model\./);
  await render(null);
  await render(settings);
  assert.match(provider().textContent, /2 \/ 3 shown/);
  await render(null);
  await read([], ['openai-oauth']);
  await read([], []);
  await render(settings);
  await click(provider());
  assert.match(card().textContent, /0 \/ 0 shown/);
  assert.equal(button('Save', card()).disabled, true);
  assert.match(document.querySelector('[data-model-provider="anthropic-oauth"]').textContent, /1 \/ 1 shown/);
});

test('an open card is refreshed into and out of an actionable error with its rows', async (t) => {
  let reply;
  const api = { invokeCapability: async () => ({ value: reply }) };
  const setup = {
    ...data.providerSetup,
    oauth: data.providerSetup.oauth.map((provider) => ({ ...provider, authenticated: true })),
  };
  const settings = { providerSetup: setup, __loadedSections: ['providerSetup', 'models'] };
  const answer = (models, completeProviders, failedProviders) => {
    reply = { models: models.map(({ model: id, ...row }) => ({ id, ...row })), completeProviders, failedProviders };
  };
  answer(data.models, ['openai-oauth', 'anthropic-oauth'], {});
  await act(async () => {
    await readModelManagementCatalog(api, true);
  });
  const opened = [];
  const root = createRoot(document.querySelector('main'));
  t.after(async () => {
    await act(async () => root.unmount());
  });
  await act(async () =>
    root.render(
      React.createElement(ModelManagementPanel, {
        api,
        data: settings,
        snapshot: { provider: 'openai-oauth', model: 'gpt-5.5' },
        pending: '',
        run: async () => undefined,
        confirm: () => {},
        openCategory: (category) => opened.push(category),
      })
    )
  );
  await click(document.querySelector('[data-model-provider="openai-oauth"]'));
  assert.ok(checkbox('gpt-5.5'));
  assert.equal(card().querySelector('.error-notice'), null);

  answer([], ['anthropic-oauth'], { 'openai-oauth': { message: 'Sign in to ChatGPT again.', errorKind: SIGNED_OUT } });
  await click(button('Refresh models', card()));
  assert.ok(card().querySelector('.error-notice'), 'the refusal the refresh answered is told');
  assert.match(card().textContent, /Provider authentication failed/);
  await click(button('Sign in', card()));
  assert.deepEqual(opened, ['providers'], 'the sign-in opens the Providers page');

  answer([option('openai-oauth', 'gpt-5.6')], ['openai-oauth', 'anthropic-oauth'], {});
  await click(button('Refresh models', card()));
  assert.equal(card().querySelector('.error-notice'), null, 'the answer that cleared it leaves no error behind');
  assert.ok(checkbox('gpt-5.6'));
});

test('providers are listed in the Providers page order', async (t) => {
  const connected = (id, extra = {}) => ({ id, name: id, authenticated: true, ...extra });
  const setup = {
    oauth: [connected('a-oauth'), connected('b-oauth')],
    api: [connected('custom-z', { custom: true }), connected('zeta-api'), connected('alpha-api')],
    local: [],
  };
  await mountLive(t, {
    providerSetup: setup,
    models: ['a-oauth', 'b-oauth', 'custom-z', 'zeta-api', 'alpha-api'].map((id) => option(id, 'm1')),
    __loadedSections: ['providerSetup', 'models'],
  });
  assert.deepEqual(providerIds(), ['a-oauth', 'b-oauth', 'zeta-api', 'alpha-api', 'custom-z']);
});

test('Antigravity ACP models appear as one grouped card and save under each real provider', async (t) => {
  const calls = [];
  const root = createRoot(document.querySelector('main'));
  t.after(async () => {
    await act(async () => root.unmount());
  });
  const acpData = {
    providerSetup: {
      oauth: [
        { id: 'openai-oauth', name: 'OpenAI', group: 'oauth', authenticated: true },
        { id: 'antigravity-oauth', name: 'Antigravity', group: 'oauth', authenticated: true },
      ],
      api: [{ id: 'openai-api', name: 'OpenAI API', group: 'api', authenticated: true }],
      local: [],
    },
    models: [
      option('openai-oauth', 'gpt-5.5'),
      option('antigravity-oauth', 'gemini-3.8-flash'),
      option('openai-api', 'gpt-5.4'),
      option('acp-antigravity', 'gemini-4-neon', { display: 'Antigravity · Gemini 4 Neon', runner: 'acp' }),
      option('acp-antigravity', 'gemini-3.8-flash', {
        display: 'Antigravity · Gemini 3.8 Flash',
        runner: 'acp',
        savedHidden: true,
      }),
      option('acp-antigravity-cli', 'claude-opus-5-5', {
        display: 'Antigravity · Claude Opus 5.5',
        runner: 'acp',
      }),
      option('acp-antigravity-cli', 'claude-sonnet-4-6', {
        display: 'Antigravity · Claude Sonnet 4.6',
        runner: 'acp',
        savedHidden: true,
      }),
    ],
    __loadedSections: ['providerSetup', 'models'],
  };
  await act(async () =>
    root.render(
      React.createElement(ModelManagementPanel, {
        api: {},
        data: acpData,
        snapshot: { provider: 'acp-antigravity-cli', model: 'claude-opus-5-5' },
        pending: '',
        run: async (...args) => calls.push(args),
        confirm: () => {},
      })
    )
  );
  assert.deepEqual(providerIds(), ['openai-oauth', 'antigravity-oauth', 'acp:antigravity-oauth', 'openai-api']);
  const acpRow = document.querySelector('[data-model-provider="acp:antigravity-oauth"]');
  assert.match(acpRow.textContent, /Antigravity ACP/);
  assert.equal(acpRow.querySelector('small').textContent, 'ACP');
  assert.match(acpRow.textContent, /2 \/ 4 shown/);

  await click(acpRow);
  assert.equal(card().querySelector('[data-model-card]').dataset.modelCard, 'acp:antigravity-oauth');
  assert.match(card().querySelector('[data-model-row="claude-opus-5-5"]').textContent, /In use/);
  assert.equal(card().querySelector('[data-model-row="gemini-4-neon"]').textContent.includes('In use'), false);

  await click(card().querySelector('[data-model-row="gemini-4-neon"] button[aria-pressed]'));
  await click(card().querySelector('[data-model-row="claude-opus-5-5"] button[aria-pressed]'));
  await click(checkbox('claude-sonnet-4-6'));
  assert.match(card().textContent, /3 changed/);

  await click(button('Save', card()));
  assert.deepEqual(
    calls.map((call) => call.slice(0, 2)),
    [
      ['setModelPreferences', ['acp-antigravity', [{ model: 'gemini-4-neon', favorite: true }]]],
      [
        'setModelPreferences',
        [
          'acp-antigravity-cli',
          [
            { model: 'claude-opus-5-5', favorite: true },
            { model: 'claude-sonnet-4-6', hidden: false },
          ],
        ],
      ],
    ]
  );
  assert.equal(card(), null);
});

test('Open model management deep-link for a secondary ACP provider opens its grouped card', async (t) => {
  requestModelManagementProvider('acp-antigravity-cli');
  await mountLive(t, {
    providerSetup: {
      oauth: [{ id: 'openai-oauth', name: 'OpenAI', group: 'oauth', authenticated: true }],
      api: [{ id: 'openai-api', name: 'OpenAI API', group: 'api', authenticated: true }],
      local: [],
    },
    models: [
      option('openai-oauth', 'gpt-5.5'),
      option('openai-api', 'gpt-5.4'),
      option('acp-antigravity', 'gemini-4-neon', { display: 'Antigravity · Gemini 4 Neon', runner: 'acp' }),
      option('acp-antigravity-cli', 'claude-opus-5-5', {
        display: 'Antigravity · Claude Opus 5.5',
        runner: 'acp',
      }),
    ],
    __loadedSections: ['providerSetup', 'models'],
  });
  assert.deepEqual(providerIds(), ['openai-oauth', 'acp:antigravity-oauth', 'openai-api']);
  assert.equal(card()?.querySelector('[data-model-card]').dataset.modelCard, 'acp:antigravity-oauth');
  assert.ok(card().querySelector('[data-model-row="gemini-4-neon"]'));
  assert.ok(card().querySelector('[data-model-row="claude-opus-5-5"]'));
});

test('an open Antigravity ACP card keeps its edits when the other preset arrives later', async (t) => {
  const initial = {
    providerSetup: {
      oauth: [{ id: 'openai-oauth', name: 'OpenAI', group: 'oauth', authenticated: true }],
      api: [],
      local: [],
    },
    models: [
      option('openai-oauth', 'gpt-5.5'),
      option('acp-antigravity-cli', 'claude-opus-5-5', {
        display: 'Antigravity · Claude Opus 5.5',
        runner: 'acp',
      }),
    ],
    __loadedSections: ['providerSetup', 'models'],
  };
  const render = await mountLive(t, initial);
  await click(document.querySelector('[data-model-provider="acp:antigravity-oauth"]'));
  await click(card().querySelector('[data-model-row="claude-opus-5-5"] button[aria-pressed]'));
  assert.match(card().textContent, /1 changed/);

  // Official preset rows arrive ahead of CLI rows on a later catalog update.
  await render({
    ...initial,
    models: [
      option('openai-oauth', 'gpt-5.5'),
      option('acp-antigravity', 'gemini-4-neon', { display: 'Antigravity · Gemini 4 Neon', runner: 'acp' }),
      option('acp-antigravity-cli', 'claude-opus-5-5', {
        display: 'Antigravity · Claude Opus 5.5',
        runner: 'acp',
      }),
    ],
  });
  assert.equal(card()?.querySelector('[data-model-card]').dataset.modelCard, 'acp:antigravity-oauth');
  assert.ok(card().querySelector('[data-model-row="gemini-4-neon"]'));
  assert.equal(
    card().querySelector('[data-model-row="claude-opus-5-5"] button[aria-pressed]').getAttribute('aria-pressed'),
    'true'
  );
  assert.match(card().textContent, /1 changed/);
});

test('a grouped card whose second provider refuses the save stays open with the error, and saves on the next try', async (t) => {
  let refuse = true;
  const calls = [];
  const root = createRoot(document.querySelector('main'));
  t.after(async () => {
    await act(async () => root.unmount());
  });
  await act(async () =>
    root.render(
      React.createElement(ModelManagementPanel, {
        api: {},
        data: {
          providerSetup: {
            oauth: [{ id: 'openai-oauth', name: 'OpenAI', group: 'oauth', authenticated: true }],
            api: [],
            local: [],
          },
          models: [
            option('openai-oauth', 'gpt-5.5'),
            option('acp-antigravity', 'gemini-4-neon', { display: 'Antigravity · Gemini 4 Neon', runner: 'acp' }),
            option('acp-antigravity-cli', 'claude-opus-5-5', {
              display: 'Antigravity · Claude Opus 5.5',
              runner: 'acp',
            }),
          ],
          __loadedSections: ['providerSetup', 'models'],
        },
        snapshot: { provider: 'openai-oauth', model: 'gpt-5.5' },
        pending: '',
        run: async (_capability, [provider]) => {
          calls.push(provider);
          if (provider === 'acp-antigravity-cli' && refuse) throw new Error('the agent refused the save');
        },
        confirm: () => {},
      })
    )
  );
  await click(document.querySelector('[data-model-provider="acp:antigravity-oauth"]'));
  await click(card().querySelector('[data-model-row="gemini-4-neon"] button[aria-pressed]'));
  await click(card().querySelector('[data-model-row="claude-opus-5-5"] button[aria-pressed]'));

  await click(button('Save', card()));
  assert.ok(card(), 'the card stays open');
  assert.ok(card().querySelector('[role="alert"]'), 'the failure is shown in the card');
  assert.equal(button('Save', card()).disabled, false);

  refuse = false;
  await click(button('Save', card()));
  assert.equal(card(), null);
  assert.equal(calls.at(-1), 'acp-antigravity-cli');
});

const acpCardData = {
  providerSetup: {
    oauth: [{ id: 'openai-oauth', name: 'OpenAI', group: 'oauth', authenticated: true }],
    api: [],
    local: [],
  },
  models: [
    option('openai-oauth', 'gpt-5.5'),
    option('acp-antigravity', 'gemini-4-neon', { display: 'Antigravity · Gemini 4 Neon', runner: 'acp' }),
    option('acp-antigravity-cli', 'claude-opus-5-5', { display: 'Antigravity · Claude Opus 5.5', runner: 'acp' }),
  ],
  __loadedSections: ['providerSetup', 'models'],
};

const acpRows = acpCardData.models.filter((row) => row.runner === 'acp');

/** A stand-in for the core. Each setModelPreferences call is refused before it commits, commits and then rejects (its
 *  call's own snapshot read failed), or commits, as `outcomeOf(provider)` says; listProviderModels answers what is
 *  stored while `readable`, leaving out the providers in `missing` (a partial answer). */
function preferenceStore(outcomeOf) {
  const stored = new Map(acpRows.map((row) => [`${row.provider}/${row.model}`, { favorite: false }]));
  const writes = [];
  const store = {
    readable: true,
    missing: new Set(),
    writes,
    stored: () => structuredClone(Object.fromEntries(stored)),
  };
  store.run = async (_capability, [provider, changes]) => {
    const outcome = outcomeOf(provider);
    writes.push([provider, changes]);
    if (outcome === 'refused') throw new Error('connection lost');
    for (const change of changes) {
      const row = stored.get(`${provider}/${change.model}`);
      if (change.hidden !== undefined) row.hidden = change.hidden;
      if (change.favorite !== undefined) row.favorite = change.favorite;
    }
    if (outcome === 'committed, then rejected') throw new Error('connection lost');
  };
  store.api = {
    invokeCapability: async ({ capability }) => {
      assert.equal(capability, 'listProviderModels');
      if (!store.readable) throw new Error('connection lost');
      const models = acpRows
        .filter((row) => !store.missing.has(row.provider))
        .map(({ model: id, ...row }) => {
          const saved = stored.get(`${row.provider}/${id}`);
          return {
            id,
            ...row,
            ...(saved.hidden === undefined ? {} : { savedHidden: saved.hidden }),
            ...(saved.favorite ? { favorite: true } : {}),
          };
        });
      const answered = [...new Set(acpRows.map((row) => row.provider))].filter((id) => !store.missing.has(id));
      return { value: { models, completeProviders: answered, failedProviders: {} } };
    },
  };
  return store;
}

const star = (model) => card().querySelector(`[data-model-row="${model}"] button[aria-pressed]`);
const rowName = (model) => card().querySelector(`[data-model-row="${model}"] .model-mgmt-name`).textContent;
const notice = () => card().querySelector('.error-notice').textContent;
const GEMINI = ['acp-antigravity', [{ model: 'gemini-4-neon', favorite: true }]];
const CLAUDE = ['acp-antigravity-cli', [{ model: 'claude-opus-5-5', favorite: true }]];
const starsKept = () => {
  assert.equal(star('gemini-4-neon').getAttribute('aria-pressed'), 'true', 'the edits stay');
  assert.equal(star('claude-opus-5-5').getAttribute('aria-pressed'), 'true');
};

async function mountAcpCard(t, store) {
  const root = createRoot(document.querySelector('main'));
  t.after(async () => {
    await act(async () => root.unmount());
  });
  await act(async () =>
    root.render(
      React.createElement(ModelManagementPanel, {
        api: store.api,
        data: acpCardData,
        snapshot: { provider: 'openai-oauth', model: 'gpt-5.5' },
        pending: '',
        run: store.run,
        confirm: () => {},
      })
    )
  );
  await click(document.querySelector('[data-model-provider="acp:antigravity-oauth"]'));
  await click(star('gemini-4-neon'));
  await click(star('claude-opus-5-5'));
}

test('a provider missing from a partial read-back is not confirmed, and nothing is undone', async (t) => {
  const store = preferenceStore((provider) => (provider === 'acp-antigravity-cli' ? 'refused' : 'committed'));
  store.missing.add('acp-antigravity-cli');
  await mountAcpCard(t, store);

  await click(button('Save', card()));
  assert.deepEqual(store.writes, [GEMINI, CLAUDE], 'no write the edits do not require');
  assert.ok(card(), 'the card stays open');
  assert.match(notice(), /Couldn't confirm which changes were saved\./);
  assert.ok(notice().includes(`Saved: ${rowName('gemini-4-neon')}.`), notice());
  assert.ok(notice().includes(`Not confirmed: ${rowName('claude-opus-5-5')}.`), notice());
  starsKept();
  assert.match(card().textContent, /1 changed/, 'only what is not confirmed is left to save');
});

test('edits made after an unconfirmed save survive Check again', async (t) => {
  const store = preferenceStore((provider) =>
    provider === 'acp-antigravity-cli' ? 'committed, then rejected' : 'committed'
  );
  store.readable = false;
  await mountAcpCard(t, store);

  await click(button('Save', card()));
  assert.match(notice(), new RegExp(`Not confirmed: .*${rowName('claude-opus-5-5')}`));
  await click(checkbox('gemini-4-neon'));
  assert.equal(checkbox('gemini-4-neon').checked, false);

  store.readable = true;
  await click(button('Check again', card()));
  assert.ok(card(), 'an unsaved edit keeps the card open');
  assert.equal(checkbox('gemini-4-neon').checked, false, 'the later edit stays');
  starsKept();
  assert.match(card().textContent, /1 changed/);
  assert.deepEqual(store.writes, [GEMINI, CLAUDE], 'Check again writes nothing');

  await click(button('Save', card()));
  assert.deepEqual(store.writes.at(-1), ['acp-antigravity', [{ model: 'gemini-4-neon', hidden: true }]]);
  assert.equal(store.writes.length, 3);
  assert.equal(card(), null);
});

test('Check again only reads, and Save again writes only what is not saved', async (t) => {
  let refuse = true;
  const store = preferenceStore((provider) => (provider === 'acp-antigravity-cli' && refuse ? 'refused' : 'committed'));
  store.readable = false;
  await mountAcpCard(t, store);

  await click(button('Save', card()));
  assert.match(notice(), /Couldn't confirm which changes were saved\./);
  store.readable = true;
  await click(button('Check again', card()));
  assert.deepEqual(store.writes, [GEMINI, CLAUDE], 'Check again writes nothing');
  assert.match(notice(), /Only some changes were saved\./);
  assert.ok(notice().includes(`Saved: ${rowName('gemini-4-neon')}.`), notice());
  assert.ok(notice().includes(`Not saved: ${rowName('claude-opus-5-5')}.`), notice());
  assert.equal(button('Check again', card()), undefined, 'nothing is left unconfirmed');
  starsKept();
  assert.match(card().textContent, /1 changed/);

  refuse = false;
  await click(button('Save', card()));
  assert.deepEqual(store.writes, [GEMINI, CLAUDE, CLAUDE], 'only the remainder is written');
  assert.equal(card(), null);
  for (const row of Object.values(store.stored())) assert.equal(row.favorite, true);
});

test('a failed save sends no write the current edits do not require', async (t) => {
  const store = preferenceStore((provider) => (provider === 'acp-antigravity-cli' ? 'refused' : 'committed'));
  await mountAcpCard(t, store);

  await click(button('Save', card()));
  assert.ok(notice().includes(`Saved: ${rowName('gemini-4-neon')}.`), notice());
  assert.ok(notice().includes(`Not saved: ${rowName('claude-opus-5-5')}.`), notice());
  await click(star('claude-opus-5-5'));
  assert.equal(card().textContent.includes('changed'), false, 'what is left matches what is stored');
  assert.equal(button('Save', card()).disabled, true);
  await click(button('Cancel', card()));
  assert.equal(card(), null);
  assert.deepEqual(store.writes, [GEMINI, CLAUDE]);
  assert.deepEqual(store.stored()['acp-antigravity/gemini-4-neon'], { favorite: true }, 'as the notice said');
});

test('a catalog refresh after an unconfirmed save is the newer stored state', async (t) => {
  const store = preferenceStore((provider) =>
    provider === 'acp-antigravity-cli' ? 'committed, then rejected' : 'committed'
  );
  store.missing.add('acp-antigravity-cli');
  await mountAcpCard(t, store);

  await click(button('Save', card()));
  assert.ok(notice().includes(`Not confirmed: ${rowName('claude-opus-5-5')}.`), notice());
  assert.match(card().textContent, /1 changed/);

  store.missing.clear();
  await click(button('Refresh models', card()));
  starsKept();
  assert.equal(card().textContent.includes('changed'), false, 'the refresh confirmed both providers');
  assert.equal(button('Save', card()).disabled, true);
  assert.ok(notice().includes(`Saved: ${rowName('gemini-4-neon')}, ${rowName('claude-opus-5-5')}.`), notice());
  assert.equal(button('Check again', card()), undefined);
  assert.deepEqual(store.writes, [GEMINI, CLAUDE]);
});

test('a save the first provider refuses lists every model as not saved', async (t) => {
  const store = preferenceStore((provider) => (provider === 'acp-antigravity' ? 'refused' : 'committed'));
  await mountAcpCard(t, store);

  await click(button('Save', card()));
  assert.deepEqual(store.writes, [GEMINI]);
  assert.ok(
    card()
      .querySelector('[role="alert"]')
      .textContent.includes(`Not saved: ${rowName('gemini-4-neon')}, ${rowName('claude-opus-5-5')}.`),
    notice()
  );
  starsKept();
});

test('a save that commits before its call rejects reads back as saved once Check again can read it', async (t) => {
  const store = preferenceStore((provider) =>
    provider === 'acp-antigravity-cli' ? 'committed, then rejected' : 'committed'
  );
  store.readable = false;
  await mountAcpCard(t, store);

  await click(button('Save', card()));
  assert.match(notice(), /Couldn't confirm which changes were saved\./);
  starsKept();
  store.readable = true;
  await click(button('Check again', card()));
  assert.equal(card(), null, 'nothing differs from what is stored');
  assert.deepEqual(store.writes, [GEMINI, CLAUDE]);
});

test('the Persistent usage note follows the connected providers list, right below it', async (t) => {
  const PERSISTENT_LEVELS = [
    { value: 'high', label: 'High' },
    { value: 'persistent', label: 'Persistent' },
  ];
  const root = createRoot(document.querySelector('main'));
  t.after(async () => {
    await act(async () => root.unmount());
  });
  const render = (providerSetup, models) =>
    act(async () =>
      root.render(
        React.createElement(ModelManagementPanel, {
          api: {},
          data: { providerSetup, models, __loadedSections: ['providerSetup', 'models'] },
          snapshot: {},
          pending: '',
          run: () => {},
          confirm: () => {},
        })
      )
    );
  const note = () => document.querySelector('[data-settings-note="persistent"]');
  const apiKey = { id: 'openai', name: 'OpenAI API', group: 'api', authenticated: true };
  const persistentRow = option('openai', 'gpt-6.3-astra', { effortOptions: PERSISTENT_LEVELS });

  await render({ oauth: [], api: [apiKey], local: [] }, [persistentRow]);
  assert.match(
    note().textContent,
    /Persistent mode.*Keep working on long-running tasks\. You may reach your usage limits sooner\./
  );
  const providersGroup = document.querySelector('[data-model-provider="openai"]').closest('.settings-group');
  assert.equal(providersGroup.nextElementSibling, note().closest('.settings-group'), 'right below the providers');

  // The provider is gone but its row lingers in the catalog (an incomplete answer keeps rows).
  await render({ oauth: [], api: [{ ...apiKey, authenticated: false }], local: [] }, [persistentRow]);
  assert.match(document.querySelector('main').textContent, /No connected providers/);
  assert.equal(note(), null);

  // A connected provider whose models do not take it.
  await render({ oauth: [], api: [apiKey], local: [] }, [option('openai', 'gpt-6.3-astra-mini')]);
  assert.equal(note(), null);
});
