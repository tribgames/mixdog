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

const REQUEST_REFUSED = { kind: 'invalid_request', code: '', status: 0, retryAfterMs: null, resetAt: null };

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
const star = (model) => card().querySelector(`[data-model-row="${model}"] button[aria-pressed]`);
const click = (node) => act(async () => node.click());

test('Save sends every changed model at once and closes the card', async (t) => {
  const calls = [];
  await mount(t, async (...args) => calls.push(args));
  await click(document.querySelector('[data-model-provider="openai-oauth"]'));
  await click(checkbox('gpt-5.4'));
  await click(star('gpt-5.5'));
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
  await click(star('gemini-4-neon'));
  await click(star('claude-opus-5-5'));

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
