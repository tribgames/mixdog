import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import {
  OAuthControl,
  ProviderAccountsList,
  SidebarUsage,
  getUsageDashboardSnapshot,
  harness,
  inlineAccountsFixture,
  publishUsageDashboard,
  usagePinEntries,
} from './provider-accounts-fixtures.mjs';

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
