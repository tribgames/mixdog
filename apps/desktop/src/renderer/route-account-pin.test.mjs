// #532: a route's primary model may be pinned to one of its provider's
// accounts. The pin is a row of the model menu; a pin that cannot serve (held,
// at its cap, or gone) is marked and says why.
import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Node', 'HTMLElement', 'Event', 'KeyboardEvent', 'navigator'],
});
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);
after(restore);

const RESET = Date.now() + 2 * 3_600_000;
const LATER = RESET + 5 * 3_600_000;
const roster = {
  selectedId: 'a',
  policy: 'limit',
  accounts: [
    {
      id: 'a',
      label: 'Work',
      holds: [],
      usage: {
        windows: [
          { label: '5H', usedPct: 34 },
          { label: '7D', usedPct: 61 },
        ],
      },
    },
    {
      id: 'b',
      label: 'Personal',
      usageCap: 80,
      capReached: true,
      limit: { scope: 'account' },
      holds: [{ scope: { kind: 'account' }, cap: true, resetAt: RESET }],
      usage: { windows: [{ label: '5H', usedPct: 82, resetAt: RESET }] },
    },
  ],
};
let served = roster;
let reads = 0;
let lastRead = Promise.resolve();
window.mixdogDesktop = {
  rendererDiagnostic() {},
  invokeCapability({ capability, args }) {
    assert.equal(capability, 'getProviderAccounts');
    reads += 1;
    lastRead = Promise.resolve({ value: args[0] === 'openai-oauth' ? served : { selectedId: null, accounts: [] } });
    return lastRead;
  },
};

/** Serves `next` as the provider's roster for the rest of the test. */
function serve(t, next) {
  served = next;
  t.after(() => {
    served = roster;
  });
}

/** Waits for the roster read started after `before` reads to be published. */
async function rosterRead(before) {
  await waitFor(() => reads > before);
  // The read's answer is published once its promise settles; every reaction to it has run by the next task.
  await act(async () => {
    await lastRead;
    await new Promise((resolve) => window.setTimeout(resolve, 0));
  });
}

const { createRoot } = await import('react-dom/client');
const { ModelRouteEditor } = await import('./ModelRouteEditor.tsx');
const { t: translate } = await import('./i18n.ts');
const { usageResetText } = await import('./usage-window-text.ts');
const { modelDisplayName } = await import('./provider-display.tsx');
const { AgentRouteRow } = await import('./workflows-agent-rows.tsx');

const models = [{ provider: 'openai-oauth', model: 'gpt-5.5', effortOptions: [] }];

async function openMenu(t, props) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const changes = [];
  await act(async () =>
    root.render(React.createElement(ModelRouteEditor, { models, onChange: (next) => changes.push(next), ...props }))
  );
  await act(async () => host.querySelector('.mx-pick-room button').click());
  return changes;
}

const rows = () => [...document.querySelectorAll('.route-sheet-rows > .route-sheet-row')];
const accountRow = () => rows().find((row) => row.textContent.startsWith(translate('Account')));

test('a pinned route shows its account, marked with why it cannot serve, and lists every account with its usage', async (t) => {
  const changes = await openMenu(t, {
    accountPin: true,
    value: { provider: 'openai-oauth', model: 'gpt-5.5', account: 'b' },
  });
  await waitFor(() => accountRow());
  assert.equal(accountRow().textContent, `${translate('Account')}Personal`);
  const dot = accountRow().querySelector('.route-account-dot');
  assert.equal(dot?.getAttribute('aria-label'), translate('The pinned account reached its usage cap'));

  await act(async () => accountRow().click());
  const options = [...document.querySelectorAll('.route-sheet-option')];
  assert.deepEqual(
    options.map((option) => [
      option.querySelector('span > span')?.textContent,
      option.querySelector('small')?.textContent,
    ]),
    [
      [translate('Auto'), undefined],
      ['Work', '5H 34% · 7D 61%'],
      ['Personal', `${translate('Usage cap reached')} · ${usageResetText(RESET)}`],
    ]
  );
  assert.equal(options[2].getAttribute('aria-checked'), 'true');
  assert.ok(options[2].querySelector('small.route-sheet-option-warning'), 'the held account reads as a warning');

  await act(async () => options[1].click());
  assert.equal(changes.at(-1).account, 'a');
});

test('choosing Auto clears the pin by name; an unpinned route writes no account at all', async (t) => {
  const changes = await openMenu(t, {
    accountPin: true,
    value: { provider: 'openai-oauth', model: 'gpt-5.5', account: 'a' },
  });
  await waitFor(() => accountRow());
  assert.equal(accountRow().querySelector('.route-account-dot'), null, 'a usable pin is not marked');
  await act(async () => accountRow().click());
  await act(async () => document.querySelector('.route-sheet-option').click());
  assert.equal(changes.at(-1).account, null);
});

test('a pin to an account the provider no longer has stays listed, checked, as not found', async (t) => {
  await openMenu(t, { accountPin: true, value: { provider: 'openai-oauth', model: 'gpt-5.5', account: 'gone' } });
  await waitFor(() => accountRow()?.querySelector('.route-account-dot'));
  assert.equal(
    accountRow().querySelector('.route-account-dot').getAttribute('aria-label'),
    translate('The pinned account was not found')
  );
  await act(async () => accountRow().click());
  const last = [...document.querySelectorAll('.route-sheet-option')].at(-1);
  assert.equal(last.getAttribute('aria-checked'), 'true');
  assert.equal(last.querySelector('small').textContent, translate('Account missing'));
});

test('a pin reads only the limits over its own model, and serves again once every one of them has lifted', async (t) => {
  serve(t, {
    selectedId: 'a',
    accounts: [
      {
        id: 'a',
        label: 'Work',
        holds: [{ scope: { kind: 'model', models: ['fable'] }, cap: true, resetAt: RESET }],
        usage: { windows: [{ label: '5H', usedPct: 20 }] },
      },
      {
        id: 'b',
        label: 'Personal',
        holds: [
          { scope: { kind: 'model', models: ['gpt'] }, cap: false, resetAt: RESET },
          { scope: { kind: 'account' }, cap: true, resetAt: LATER },
        ],
        usage: { windows: [{ label: '5H', usedPct: 30 }] },
      },
    ],
  });
  const before = reads;
  await openMenu(t, { accountPin: true, value: { provider: 'openai-oauth', model: 'gpt-5.5', account: 'a' } });
  await rosterRead(before);
  assert.equal(accountRow().querySelector('.route-account-dot'), null, "another family's cap does not hold this route");
  await act(async () => accountRow().click());
  const options = [...document.querySelectorAll('.route-sheet-option')];
  assert.deepEqual(
    options.slice(1).map((option) => option.querySelector('small')?.textContent),
    ['5H 20%', `${translate('Limit reached')} · ${usageResetText(LATER)}`]
  );
});

test("a pin held by a limit on its model alone is marked with that limit's reason", async (t) => {
  serve(t, {
    selectedId: 'a',
    accounts: [
      { id: 'a', label: 'Work', holds: [], usage: { windows: [] } },
      {
        id: 'b',
        label: 'Personal',
        limit: { scope: 'model', families: ['GPT'] },
        holds: [{ scope: { kind: 'model', models: ['gpt'] }, cap: false, resetAt: RESET }],
        usage: { windows: [] },
      },
    ],
  });
  const before = reads;
  await openMenu(t, { accountPin: true, value: { provider: 'openai-oauth', model: 'gpt-5.5', account: 'b' } });
  await rosterRead(before);
  assert.equal(
    accountRow().querySelector('.route-account-dot')?.getAttribute('aria-label'),
    translate('The pinned account reached its limit')
  );
});

test('the account row leaves once the provider has a single account', async (t) => {
  serve(t, { selectedId: 'a', accounts: [{ id: 'a', label: 'Work', holds: [], usage: { windows: [] } }] });
  const before = reads;
  await openMenu(t, { accountPin: true, value: { provider: 'openai-oauth', model: 'gpt-5.5', account: 'a' } });
  await rosterRead(before);
  assert.deepEqual(
    rows().map((row) => row.textContent),
    [`${translate('Model')}${modelDisplayName('gpt-5.5', 'openai-oauth')}`]
  );
});

test('a fallback row offers no account row', async (t) => {
  await openMenu(t, { value: { provider: 'openai-oauth', model: 'gpt-5.5' } });
  assert.deepEqual(
    rows().map((row) => row.textContent),
    [`${translate('Model')}${modelDisplayName('gpt-5.5', 'openai-oauth')}`]
  );
});

test('a pinned Workflows agent row adds its account to the model line; an unpinned row reads as before', async (t) => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const row = (account) =>
    React.createElement(AgentRouteRow, {
      agent: { id: 'worker', label: 'Worker', description: '', custom: false, userOverride: false, contact: false },
      route: { provider: 'openai-oauth', model: 'gpt-5.5', ...(account ? { account } : {}) },
      disabled: false,
      models,
      busy: false,
      reorderProps: {},
      onOpen() {},
      onOpenMenu() {},
    });
  await act(async () => root.render(row('')));
  const button = () => host.querySelector('.workflows-agent-summary-row');
  const line = () => host.querySelector('.agent-route-summary').textContent;
  const plain = line();
  const model = modelDisplayName('gpt-5.5', 'openai-oauth');
  assert.equal(plain, model, 'an unpinned row shows the model alone');
  assert.equal(button().dataset.tooltip, translate('Agent settings'));

  await act(async () => root.render(row('a')));
  await waitFor(() => line() === `${plain} · Work`);
  assert.equal(button().dataset.tooltip, `${model} · Work`);
  assert.equal(host.querySelector('.route-account-dot'), null, 'a usable pin shows no dot');

  await act(async () => root.render(row('b')));
  await waitFor(() => host.querySelector('.route-account-dot'));
  assert.equal(line(), `${plain} · Personal`);
  assert.equal(
    button().dataset.tooltip,
    `${model} · Personal\n${translate('The pinned account reached its usage cap')}`
  );

  await act(async () => root.render(row('')));
  assert.equal(line(), plain, 'leaving the pin restores the line');
  assert.equal(button().dataset.tooltip, translate('Agent settings'));
});
