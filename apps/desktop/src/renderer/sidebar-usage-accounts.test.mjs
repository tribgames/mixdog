import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { SidebarUsage } from './SidebarUsage.tsx';
import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';
import { useUsageAccountPools } from './usage-account-pools.ts';
import { publishUsageDashboard } from './usage-dashboard-store.ts';
import { DESKTOP_TOAST_EVENT } from './desktop-toasts.tsx';

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const DAY = 86_400_000;
const dashboard = {
  rows: [
    {
      id: 'openai-oauth',
      group: 'oauth',
      authenticated: true,
      windows: [{ label: '7D', usedPct: 5 }],
    },
    {
      id: 'anthropic-oauth',
      group: 'oauth',
      authenticated: true,
      windows: [
        { label: '5H', usedPct: 31 },
        { label: '7D', usedPct: 8 },
      ],
    },
  ],
};

// Provider settings order: Personal (in use), an email-only account that hit
// its limit, and an account known only by its id.
function pools() {
  return {
    'anthropic-oauth': {
      selectedId: 'p',
      auto: true,
      accounts: [
        {
          id: 'p',
          label: 'Personal',
          email: 'me@example.test',
          usage: {
            windows: [
              { label: '5H', usedPct: 31 },
              { label: '7D', usedPct: 8 },
            ],
          },
        },
        {
          id: 'd',
          label: '',
          email: 'dev@example.test',
          blockedUntil: Date.now() + 2 * DAY + 5_400_000,
          limit: { scope: 'account' },
          usage: {
            windows: [
              { label: '5H', usedPct: 0 },
              { label: '7D', usedPct: 97, resetAt: Date.now() + 2 * DAY + 5_400_000 },
            ],
          },
        },
        { id: 'z', label: '', email: '', usage: { windows: [{ label: '7D', usedPct: 50 }] } },
      ],
    },
    'openai-oauth': {
      selectedId: 'o',
      auto: true,
      accounts: [{ id: 'o', label: 'Default', usage: { windows: [{ label: '7D', usedPct: 5 }] } }],
    },
  };
}

const usageApi = {
  async invokeCapability({ capability, args }) {
    assert.equal(capability, 'getProviderAccounts');
    return { value: pools()[args[0]] ?? { selectedId: null, accounts: [] } };
  },
};

const text = (node) => node?.textContent ?? null;
const claudeRow = () => document.querySelector('[data-usage-provider="claude"]');

async function mountPanel(t, props = {}) {
  const { root } = installTestDom(t, { expose: ['HTMLElement', 'Node', 'Element'], rootId: 'root' });
  globalThis.ResizeObserver = class {
    observe() {}
    disconnect() {}
  };
  publishUsageDashboard(dashboard);
  await act(async () => root.render(React.createElement(SidebarUsage, { api: usageApi, ...props })));
  return root;
}

test('expanded: one block per account with no index badge, name, email, in-use dot and red reset', async (t) => {
  await mountPanel(t, { accountsExpanded: true });
  await waitFor(() => claudeRow().querySelectorAll('.sidebar-usage-account').length === 3);
  const accounts = [...claudeRow().querySelectorAll('.sidebar-usage-account')];
  assert.equal(document.querySelector('.sidebar-usage-account-index'), null);
  assert.equal(text(claudeRow().querySelector('.sidebar-usage-account-count')), '3 accounts');
  assert.equal(claudeRow().querySelector('.provider-account-picker-trigger.has-label'), null);
  // The email follows the name only when a label exists.
  assert.deepEqual(
    accounts.map((account) => text(account.querySelector('.sidebar-usage-account-email'))),
    ['me@example.test', null, null]
  );
  // Registered label, then email, then id.
  assert.deepEqual(
    accounts.map((account) => text(account.querySelector('.sidebar-usage-account-name'))),
    ['Personal', 'dev@example.test', 'z']
  );
  assert.deepEqual(
    accounts.map((account) => account.querySelector('.sidebar-usage-account-inuse') !== null),
    [true, false, false]
  );
  assert.deepEqual(
    accounts.map((account) => text(account.querySelector('.sidebar-usage-account-limit'))),
    [null, 'Resets in 2d 02h', null]
  );
  // Each account repeats the existing meter grammar for its own windows.
  assert.deepEqual(
    accounts.map((account) =>
      [...account.querySelectorAll('.sidebar-usage-meter')].map((meter) => text(meter.querySelector('b')))
    ),
    [['31%', '8%'], ['0%', '97%'], ['50%']]
  );
  // The provider's own meter list is replaced, and single-account providers are unchanged.
  assert.equal(claudeRow().querySelector(':scope > .sidebar-usage-meters'), null);
  const codex = document.querySelector('[data-usage-provider="codex"]');
  assert.equal(codex.querySelectorAll('.sidebar-usage-account').length, 0);
  assert.equal(codex.querySelectorAll('.sidebar-usage-meter').length, 1);
});

const roster = (accounts) => ({ selectedId: accounts[0]?.id ?? null, auto: true, accounts });

// ── Shared account reads ────────────────────────────────────────────────

function Probe({ api, providers, label }) {
  const pools = useUsageAccountPools(api, providers, true);
  return React.createElement(
    'output',
    { 'data-probe': label },
    providers.map((provider) => (pools.get(provider)?.accounts ?? []).map((account) => account.id).join(',')).join('|')
  );
}

test('account reads: a response from a retired request never overwrites newer state', async (t) => {
  const { root } = installTestDom(t, { expose: ['HTMLElement', 'Node', 'Element'], rootId: 'root' });
  const pending = [];
  const slowApi = {
    invokeCapability: () => new Promise((resolve) => pending.push(resolve)),
  };
  const freshApi = {
    invokeCapability: async () => ({ value: roster([{ id: 'new' }]) }),
  };
  const provider = ['cursor-oauth'];
  await act(async () => root.render(React.createElement(Probe, { api: slowApi, providers: provider, label: 'a' })));
  assert.equal(pending.length, 1);
  // The watcher goes away (retiring its request); a new one reads fresh state.
  await act(async () => root.render(null));
  await act(async () => root.render(React.createElement(Probe, { api: freshApi, providers: provider, label: 'a' })));
  await waitFor(() => text(document.querySelector('[data-probe]')) === 'new');
  // The retired request resolves last with older data.
  await act(async () => pending[0]({ value: roster([{ id: 'old' }]) }));
  assert.equal(text(document.querySelector('[data-probe]')), 'new');
});

test('a credit switch the provider refuses says so, and the switch goes back', async (t) => {
  const { root, window } = installTestDom(t, { expose: ['HTMLElement', 'Node', 'Element'], rootId: 'root' });
  globalThis.ResizeObserver = class {
    observe() {}
    disconnect() {}
  };
  publishUsageDashboard({
    rows: [
      {
        id: 'openai-oauth',
        group: 'oauth',
        authenticated: true,
        windows: [{ label: '7D', usedPct: 5 }],
        credits: { unit: 'credits', balance: 62500 },
        useCredits: false,
      },
    ],
  });
  const toasts = [];
  window.addEventListener(DESKTOP_TOAST_EVENT, (event) => toasts.push([event.detail.tone, event.detail.text]));
  const api = {
    async invokeCapability({ capability, args }) {
      if (capability === 'updateProviderAccounts') throw new Error('refused');
      return usageApi.invokeCapability({ capability, args });
    },
  };
  await act(async () => root.render(React.createElement(SidebarUsage, { api })));
  const toggle = () => document.querySelector('.sidebar-usage-credit-switch input[role="switch"]');
  await waitFor(() => toggle());
  await act(async () => toggle().click());
  await waitFor(() => toasts.length > 0);
  assert.deepEqual(toasts, [['error', 'Could not save the setting.']]);
  assert.equal(toggle().checked, false);
});
