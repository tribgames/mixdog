import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import {
  OAuthControl,
  ProviderAccountsList,
  SidebarUsage,
  accountOrder,
  getUsageDashboardSnapshot,
  harness,
  inlineAccountsFixture,
  layoutRows,
  pointer,
  press,
  publishUsageDashboard,
  usagePinEntries,
} from './provider-accounts-fixtures.mjs';
import { waitFor } from './test-support/wait-for.mjs';
import { installTouchGestures } from './touch-gestures.ts';

test('inline accounts list in a popup without a dialog and select an account on click', async (t) => {
  const render = harness(t);
  const { state, api } = inlineAccountsFixture();
  await render(React.createElement(ProviderAccountsList, { api, provider: 'openai-oauth', listOnly: true }));
  assert.equal(document.querySelector('[role="dialog"]'), null);
  assert.equal(document.querySelectorAll('.provider-accounts-list li').length, 3);
  assert.equal(document.querySelector('.provider-account-auto'), null);
  await act(async () => document.querySelector('[data-account-id="b"] .provider-account-choice').click());
  assert.equal(state.pool.selectedId, 'b');
  assert.equal(
    document.querySelector('[data-account-id="b"] .provider-account-choice').getAttribute('aria-pressed'),
    'true'
  );
});

test('inline accounts support drag-and-drop priority and keyboard reorder', async (t) => {
  const render = harness(t);
  const { state, api } = inlineAccountsFixture();
  await render(React.createElement(ProviderAccountsList, { api, provider: 'openai-oauth', listOnly: true }));
  const ROW = 32;
  const captures = layoutRows(ROW);
  const choice = document.querySelector('[data-account-id="c"] .provider-account-choice');
  await act(async () => choice.dispatchEvent(pointer('pointerdown', ROW * 2 + 10)));
  await act(async () => choice.dispatchEvent(pointer('pointermove', ROW * 2 + 12)));
  // 2px, under the 4px threshold: nothing marked or captured yet, no write. Assert on
  // booleans only — a DOM node in a failed assertion makes node:assert walk
  // the whole JSDOM graph.
  const marks = () => [
    [...document.querySelectorAll('[data-reordering]')].map((row) => row.dataset.accountId),
    [...document.querySelectorAll('[data-drop-position]')].map(
      (row) => `${row.dataset.dropPosition} ${row.dataset.accountId}`
    ),
    [...document.querySelectorAll('.drag-lift-item')].map((card) => card.dataset.accountId),
  ];
  assert.deepEqual(marks(), [[], [], []]);
  assert.equal(captures.taken, 0, 'no capture before the threshold');
  await act(async () => choice.dispatchEvent(pointer('pointermove', 10)));
  assert.equal(captures.taken, 1, 'captured once the drag begins');
  assert.deepEqual(marks(), [['c'], ['before a'], ['c']], 'the held row itself follows the pointer, one line');
  assert.equal(document.querySelector('.mx-drop-zone') === null, true, 'the list is no container to drop into');
  assert.equal(document.querySelector('[data-account-id="c"] .provider-account-row').dataset.dragging, 'true');
  assert.equal(state.writes.length, 0, 'no order write until release');
  await act(async () => choice.dispatchEvent(pointer('pointerup', 10)));
  assert.deepEqual(accountOrder(state), ['c', 'a', 'b']);
  assert.deepEqual(marks(), [[], [], []], 'the marks leave with the drag');
  assert.equal(state.pool.selectedId, 'a', 'reordering does not unexpectedly change the active account');
  await act(async () =>
    document
      .querySelector('[data-account-id="b"] .provider-account-choice')
      .dispatchEvent(new window.KeyboardEvent('keydown', { key: 'ArrowUp', altKey: true, bubbles: true }))
  );
  assert.deepEqual(accountOrder(state), ['c', 'b', 'a']);
  assert.equal(state.writes.length, 2);
});

test('account rows are drag handles, and refuse a drag while a change is saving', async (t) => {
  const render = harness(t);
  const { state, api } = inlineAccountsFixture();
  let release;
  const invoke = api.invokeCapability;
  api.invokeCapability = async (request) => {
    if (request.capability === 'updateProviderAccounts') await new Promise((resolve) => (release = resolve));
    return invoke(request);
  };
  await render(React.createElement(ProviderAccountsList, { api, provider: 'pending-oauth', title: 'Pending' }));
  const ROW = 80;
  layoutRows(ROW);
  const rowOf = (id) => document.querySelector(`[data-account-id="${id}"] .provider-account-row`);
  assert.equal(rowOf('a').dataset.dragHandle, 'hold');
  assert.equal(rowOf('a').dataset.dragInvalid, undefined);
  await act(async () =>
    document
      .querySelector('[data-account-id="b"] .provider-account-name')
      .dispatchEvent(new window.KeyboardEvent('keydown', { key: 'ArrowUp', altKey: true, bubbles: true }))
  );
  assert.equal(rowOf('c').dataset.dragInvalid, '', 'a saving list shows the not-allowed cue');
  assert.equal(rowOf('c').dataset.dragHandle, undefined);
  await press(rowOf('c').querySelector('.provider-account-usage'), [ROW * 2 + 60, ROW * 2 + 50, 30]);
  assert.equal(document.querySelector('[data-reordering]') === null, true, 'no drag starts while saving');
  await act(async () => release());
  assert.deepEqual(accountOrder(state), ['b', 'a', 'c']);
  assert.equal(state.writes.length, 1, 'only the keyboard move was written');
  assert.equal(rowOf('c').dataset.dragInvalid, undefined);
});

test('Alt+arrow in the rename field moves the caret, not the account', async (t) => {
  const render = harness(t);
  const { state, api } = inlineAccountsFixture();
  await render(React.createElement(ProviderAccountsList, { api, provider: 'rename-oauth', title: 'Rename' }));
  await act(async () => document.querySelector('[data-account-id="b"] .provider-account-name').click());
  const input = document.querySelector('[data-account-id="b"] input');
  await act(async () =>
    input.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'ArrowUp', altKey: true, bubbles: true }))
  );
  assert.deepEqual(accountOrder(state), ['a', 'b', 'c']);
  assert.equal(state.writes.length, 0);
});

test('an account row drags from anywhere but its actions, and a press without movement stays a click', async (t) => {
  const render = harness(t);
  const { state, api } = inlineAccountsFixture();
  const renderActions = () => React.createElement('button', { type: 'button', className: 'settings-action' }, 'Menu');
  await render(
    React.createElement(ProviderAccountsList, { api, provider: 'click-oauth', title: 'Click', renderActions })
  );
  const ROW = 80;
  const captures = layoutRows(ROW);
  const row = (id, selector) => document.querySelector(`[data-account-id="${id}"] ${selector}`);
  const orderWrites = () => state.writes.filter((write) => write.order).length;

  const select = row('b', '.provider-account-select');
  await press(select, [ROW + 30, ROW + 31]);
  await act(async () => select.click());
  assert.equal(state.pool.selectedId, 'b', 'the switch plate still selects');
  assert.equal(captures.taken, 0, 'a click takes no pointer capture');
  assert.equal(orderWrites(), 0);

  await press(row('c', '.settings-action'), [ROW * 2 + 30, ROW * 2 + 20, 10]);
  await press(row('c', '.provider-account-name'), [ROW * 2 + 30, ROW * 2 + 20, 10], 'touch');
  assert.equal(captures.taken, 0, 'neither the actions nor a swipe start a drag');
  assert.equal(orderWrites(), 0);
  assert.deepEqual(accountOrder(state), ['a', 'b', 'c']);

  await press(row('c', '.provider-account-usage'), [ROW * 2 + 60, ROW * 2 + 50, 30]);
  assert.deepEqual(accountOrder(state), ['c', 'a', 'b'], 'a drag from the meters reorders');
  assert.equal(state.pool.selectedId, 'b');

  await act(async () =>
    row('c', '.provider-account-name').dispatchEvent(
      new window.KeyboardEvent('keydown', { key: 'ArrowDown', altKey: true, bubbles: true })
    )
  );
  assert.deepEqual(accountOrder(state), ['a', 'c', 'b'], 'Alt+arrow moves the account from any of its controls');
});

// The rows took a mouse only: on a phone the order could not be changed.
test('a finger held still on an account lifts it, like a provider; letting go moves it and selects nothing', async (t) => {
  const render = harness(t);
  const { state, api } = inlineAccountsFixture();
  await render(React.createElement(ProviderAccountsList, { api, provider: 'touch-oauth', title: 'Touch' }));
  t.after(installTouchGestures(window, 20));
  const ROW = 80;
  layoutRows(ROW);
  const row = document.querySelector('[data-account-id="c"] .provider-account-row');
  const select = row.querySelector('.provider-account-select');
  const press = (type, y) => act(async () => void select.dispatchEvent(pointer(type, y, 'touch')));
  await press('pointerdown', ROW * 2 + 30);
  await waitFor(() => row.dataset.dragging === 'true');
  assert.equal(document.querySelector('.drag-lift-item').dataset.accountId, 'c');
  await press('pointermove', 10);
  await press('pointerup', 10);
  const click = new window.MouseEvent('click', { bubbles: true, cancelable: true, detail: 1 });
  await act(async () => void select.dispatchEvent(click));
  assert.deepEqual(accountOrder(state), ['c', 'a', 'b']);
  assert.equal(state.pool.selectedId, 'a');
  assert.equal(document.querySelector('.drag-lift, [data-lifted]') === null, true);
});

test("Escape cancels a row drag before the page's own Escape handling sees it", async (t) => {
  const render = harness(t);
  const { state, api } = inlineAccountsFixture();
  await render(React.createElement(ProviderAccountsList, { api, provider: 'escape-oauth', title: 'Escape' }));
  const ROW = 80;
  layoutRows(ROW);
  let pageEscapes = 0;
  // Settings closes itself on Escape from a document capture listener.
  const closePage = (event) => {
    if (event.key !== 'Escape') return;
    event.stopPropagation();
    pageEscapes += 1;
  };
  document.addEventListener('keydown', closePage, true);
  t.after(() => document.removeEventListener('keydown', closePage, true));
  const meters = document.querySelector('[data-account-id="c"] .provider-account-usage');
  await act(async () => meters.dispatchEvent(pointer('pointerdown', ROW * 2 + 60)));
  await act(async () => meters.dispatchEvent(pointer('pointermove', 30)));
  assert.equal(document.querySelector('[data-reordering]') === null, false);
  await act(async () =>
    document.body.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
  );
  assert.equal(document.querySelector('[data-reordering], [data-drop-position], .drag-lift') === null, true);
  assert.equal(pageEscapes, 0, 'the drag owns that Escape');
  await act(async () => meters.dispatchEvent(pointer('pointerup', 30)));
  assert.deepEqual(accountOrder(state), ['a', 'b', 'c']);
  assert.equal(state.writes.length, 0);
});

test('a rejected reorder keeps the saved order and displays the failure', async (t) => {
  const render = harness(t);
  const api = {
    async invokeCapability({ capability }) {
      if (capability === 'updateProviderAccounts') throw new Error('Save failed');
      return {
        value: {
          selectedId: 'a',
          auto: true,
          accounts: ['a', 'b'].map((id) => ({ id, label: id, authenticated: true })),
        },
      };
    },
  };
  await render(React.createElement(ProviderAccountsList, { api, provider: 'openai-oauth' }));
  await act(async () =>
    document
      .querySelector('[data-account-id="b"] .provider-account-name')
      .dispatchEvent(new window.KeyboardEvent('keydown', { key: 'ArrowUp', altKey: true, bubbles: true }))
  );
  assert.deepEqual(
    [...document.querySelectorAll('[data-account-id]')].map((row) => row.dataset.accountId),
    ['a', 'b']
  );
  // An unclassified failure reads its own text, never a generic line.
  const notice = document.querySelector('[role="alert"]');
  assert.equal(notice.querySelector('.error-notice-copy').textContent, 'Save failed');
});

test('add account starts a separate login instead of reconnecting the existing credential', async (t) => {
  const render = harness(t);
  const calls = [];
  await render(
    React.createElement(OAuthControl, {
      api: {},
      provider: { id: 'openai-oauth', authenticated: true },
      disabled: false,
      addAccount: true,
      run: async (...args) => {
        calls.push(args);
        return undefined;
      },
    })
  );
  await act(async () => document.querySelector('button').click());
  assert.deepEqual(calls[0][1], ['openai-oauth', { addAccount: true }]);
  assert.equal(document.querySelector('button').getAttribute('aria-label'), 'Add account');
  assert.equal(document.querySelector('input'), null);
});

test('provider popup preserves meters and opens only an account list beside the provider', async (t) => {
  const render = harness(t);
  publishUsageDashboard({
    rows: [{ id: 'openai-oauth', group: 'oauth', authenticated: true, windows: [{ label: '7D', usedPct: 39 }] }],
  });
  let added = 0;
  let pinned = 0;
  const api = {
    async invokeCapability({ capability, args }) {
      if (capability === 'getUsageDashboard')
        return { value: { rows: [{ id: 'openai-oauth', group: 'oauth', authenticated: true }] } };
      return {
        value: {
          selectedId: 'a',
          auto: true,
          accounts:
            args[0] === 'openai-oauth'
              ? [
                  { id: 'a', label: 'Personal', authenticated: true },
                  { id: 'b', label: 'Work', authenticated: true },
                ]
              : [],
        },
      };
    },
  };
  await render(React.createElement(SidebarUsage, { api, onTogglePin: () => pinned++, onAddProviders: () => added++ }));
  assert.equal(document.querySelector('.sidebar-usage-heading .session-panel-title').textContent, 'Usage');
  const buttons = document.querySelectorAll('.sidebar-usage-heading .session-panel-action');
  assert.equal(buttons.length, 2);
  assert.ok(
    document.querySelector('.sidebar-usage-heading.session-panel-header'),
    'header shares the rail panel title grammar'
  );
  // The rail pin lives in the heading's usage menu.
  assert.equal(buttons[0].getAttribute('aria-label'), 'Usage menu');
  assert.equal(buttons[1].getAttribute('aria-label'), 'Connect provider');
  await act(async () => buttons[0].click());
  await act(async () => document.querySelector('.usage-menu [role="menuitemcheckbox"]').click());
  await act(async () => buttons[1].click());
  assert.equal(added, 1);
  assert.equal(pinned, 1);
  assert.equal(document.querySelectorAll('[data-account-id]').length, 0);
  assert.ok(document.querySelector('.sidebar-usage-meter'));
  await act(async () => document.querySelector('.provider-account-picker-trigger').click());
  assert.equal(document.querySelectorAll('[data-account-id]').length, 2);
  assert.equal(document.querySelector('[data-account-provider="anthropic-oauth"]'), null);
  assert.equal(document.querySelector('[data-provider-account-overlay] input'), null);
  assert.equal(document.querySelector('[data-provider-account-overlay] .settings-status'), null);
  assert.equal(document.querySelector('[data-provider-account-overlay] .provider-accounts-footer'), null);
  assert.equal(document.querySelector('.provider-account-picker-trigger').getAttribute('aria-expanded'), 'true');
});

test('switching accounts repaints that provider at once and confirms it with a scoped refresh', async (t) => {
  const render = harness(t);
  publishUsageDashboard({
    rows: [{ id: 'openai-oauth', group: 'oauth', authenticated: true, windows: [{ label: '7D', usedPct: 80 }] }],
  });
  const pool = {
    selectedId: 'a',
    auto: true,
    accounts: [
      { id: 'a', label: 'Personal', authenticated: true, usage: { windows: [{ label: '7D', usedPct: 80 }] } },
      { id: 'b', label: 'Work', authenticated: true, usage: { windows: [{ label: '7D', usedPct: 12 }] } },
    ],
  };
  const dashboardArgs = [];
  const api = {
    async invokeCapability({ capability, args }) {
      if (capability === 'getUsageDashboard') {
        dashboardArgs.push(args[0]);
        // The confirming request stays outstanding: the meters must already show
        // the account the user just picked.
        return await new Promise(() => {});
      }
      if (capability === 'updateProviderAccounts') pool.selectedId = args[1].selectedId;
      return { value: structuredClone(pool) };
    },
  };
  await render(React.createElement(SidebarUsage, { api }));
  assert.equal(document.querySelector('.sidebar-usage-meter b').textContent, '80%');
  await act(async () => document.querySelector('.provider-account-picker-trigger').click());
  await act(async () => document.querySelector('[data-account-id="b"] .provider-account-choice').click());
  assert.equal(pool.selectedId, 'b');
  assert.equal(document.querySelector('.sidebar-usage-meter b').textContent, '12%');
  assert.equal(dashboardArgs.length, 1);
  assert.deepEqual(dashboardArgs[0].refreshProviders, ['openai-oauth']);
  assert.equal(dashboardArgs[0].refresh, true);
});

test('switching to an account without usage clears old meters and reset credits until its live result arrives', async (t) => {
  const render = harness(t);
  const other = { id: 'anthropic-oauth', group: 'oauth', authenticated: true, windows: [{ label: '7D', usedPct: 3 }] };
  publishUsageDashboard({
    rows: [
      {
        id: 'openai-oauth',
        group: 'oauth',
        authenticated: true,
        windows: [{ label: '7D', usedPct: 39 }],
        resetCredits: { availableCount: 1, offerRevision: 'account-a:offer', availableCredits: [{ id: 'old-credit' }] },
      },
      other,
    ],
  });
  const pool = {
    selectedId: 'a',
    auto: true,
    accounts: [
      { id: 'a', label: 'Personal', authenticated: true },
      { id: 'b', label: 'Work', authenticated: true },
    ],
  };
  const dashboardArgs = [];
  let resolveUsage;
  const api = {
    async invokeCapability({ capability, args }) {
      if (capability === 'getUsageDashboard') {
        dashboardArgs.push(args[0]);
        return await new Promise((resolve) => {
          resolveUsage = resolve;
        });
      }
      if (capability === 'updateProviderAccounts') pool.selectedId = args[1].selectedId;
      return { value: structuredClone(pool) };
    },
  };
  await render(React.createElement(SidebarUsage, { api }));
  assert.equal(document.querySelector('[data-usage-provider="codex"] .sidebar-usage-meter b').textContent, '39%');
  assert.ok(document.querySelector('[data-usage-provider="codex"] .sidebar-usage-reset-credit'));
  await act(async () =>
    document.querySelector('[data-usage-provider="codex"] .provider-account-picker-trigger').click()
  );
  await act(async () => document.querySelector('[data-account-id="b"] .provider-account-choice').click());
  const codex = () => document.querySelector('[data-usage-provider="codex"]');
  assert.equal(codex().querySelector('.sidebar-usage-meter b'), null);
  assert.match(codex().querySelector('.sidebar-usage-meter-empty').textContent, /Loading usage/);
  assert.equal(codex().getAttribute('aria-busy'), 'true');
  assert.equal(document.querySelector('.sidebar-usage-reset-credit'), null);
  assert.equal(document.querySelector('[data-usage-provider="claude"] .sidebar-usage-meter b').textContent, '3%');
  assert.deepEqual(
    usagePinEntries(getUsageDashboardSnapshot().dashboard).map((row) => [row.key, row.percent]),
    [['claude', 3]]
  );
  assert.deepEqual(dashboardArgs, [{ refresh: true, refreshSetup: false, refreshProviders: ['openai-oauth'] }]);

  await act(async () =>
    resolveUsage({
      value: {
        rows: [
          { id: 'openai-oauth', group: 'oauth', authenticated: true, windows: [{ label: '7D', usedPct: 12 }] },
          other,
        ],
      },
    })
  );
  assert.equal(codex().querySelector('.sidebar-usage-meter b').textContent, '12%');
  assert.equal(codex().querySelector('.sidebar-usage-meter-empty'), null);
  assert.equal(codex().getAttribute('aria-busy'), 'false');
  assert.equal(document.querySelector('.sidebar-usage-reset-credit'), null);
  assert.deepEqual(
    usagePinEntries(getUsageDashboardSnapshot().dashboard).map((row) => [row.key, row.percent]),
    [
      ['codex', 12],
      ['claude', 3],
    ]
  );
});

test('account names are edited inline and persisted through the account API', async (t) => {
  const render = harness(t);
  const changes = [];
  const pool = { selectedId: 'a', auto: true, accounts: [{ id: 'a', label: 'Personal', authenticated: true }] };
  const api = {
    async invokeCapability({ capability, args }) {
      if (capability === 'getUsageDashboard') return { value: { rows: [] } };
      if (capability === 'updateProviderAccounts') {
        changes.push(args[1]);
        pool.accounts[0].label = args[1].rename.label;
      }
      return { value: structuredClone(pool) };
    },
  };
  await render(React.createElement(ProviderAccountsList, { api, provider: 'openai-oauth' }));
  await act(async () => document.querySelector('.provider-account-name').click());
  const input = document.querySelector('input');
  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(input, 'Work');
    input.dispatchEvent(new window.Event('input', { bubbles: true }));
    input.dispatchEvent(new window.Event('change', { bubbles: true }));
  });
  await act(async () =>
    document.querySelector('form').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
  );
  assert.deepEqual(changes, [{ rename: { id: 'a', label: 'Work' } }]);
  assert.equal(document.querySelector('.provider-account-name').textContent, 'Work');
});
