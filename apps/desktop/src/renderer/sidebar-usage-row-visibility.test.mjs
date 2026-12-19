// Per-row show/hide of the usage panel's limit rows (⋯ › Visible limits ›).
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { ActivityRail } from './ActivityRail.tsx';
import { SidebarUsage } from './SidebarUsage.tsx';
import { press } from './test-support/pointer-press.mjs';
import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';
import { publishUsageDashboard } from './usage-dashboard-store.ts';

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const PREFS_KEY = 'mixdog.desktop.usage-rail-prefs.v2';
const antigravityWindows = [
  { label: '5H', group: 'Gemini', usedPct: 10 },
  { label: '7D', group: 'Gemini', usedPct: 20 },
  { label: '5H Claude/GPT', usedPct: 0 },
  { label: '7D Claude/GPT', usedPct: 0 },
];
const dashboard = {
  rows: [
    {
      id: 'openai-oauth',
      group: 'oauth',
      authenticated: true,
      windows: [
        { label: '5H', usedPct: 12 },
        { label: '7D', usedPct: 30 },
      ],
    },
    { id: 'acp-antigravity', authenticated: true, windows: antigravityWindows },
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

const accounts = (ids, windows) => ({
  selectedId: ids[0],
  accounts: ids.map((id) => ({ id, label: id, usage: { windows } })),
});
// Account rosters carry no `group` (the Gemini rows read plain 5H/7D there).
const pools = {
  'anthropic-oauth': accounts(
    ['Personal', 'Work'],
    [
      { label: '5H', usedPct: 3 },
      { label: '7D', usedPct: 9 },
    ]
  ),
  'acp-antigravity': accounts(
    ['g1', 'g2'],
    antigravityWindows.map(({ group: _group, ...window }) => window)
  ),
};
const usageApi = {
  async invokeCapability({ capability, args }) {
    assert.equal(capability, 'getProviderAccounts');
    return { value: pools[args[0]] ?? { selectedId: null, accounts: [] } };
  },
};

const text = (node) => node?.textContent ?? null;
const meterLabels = (provider) =>
  [...document.querySelectorAll(`[data-usage-provider="${provider}"] .sidebar-usage-meter > small`)].map(text);
const rowItems = () => [...document.querySelectorAll('.usage-limits-menu [data-usage-row]')];
const groupItem = (key) => document.querySelector(`[data-usage-limit-group="${key}"]`);
const limitsItem = () => document.querySelector('[data-usage-limits]');
const limitsPanel = () => document.querySelector('.usage-limits-menu[aria-label="Visible limits"]');
const rowsPanel = () => document.querySelector('.usage-limits-menu:not([aria-label="Visible limits"])');

function installDom(t) {
  const dom = installTestDom(t, { expose: ['HTMLElement', 'Node', 'Element', 'localStorage'], rootId: 'root' });
  globalThis.ResizeObserver = class {
    observe() {}
    disconnect() {}
  };
  return dom;
}

async function mountPanel(t, props = {}, rows = dashboard) {
  const { root } = installDom(t);
  publishUsageDashboard(rows);
  const render = (extra = {}) =>
    act(async () =>
      root.render(React.createElement(SidebarUsage, { api: usageApi, onTogglePin() {}, ...props, ...extra }))
    );
  await render();
  return render;
}

async function openLimits() {
  await press(document.querySelector('.sidebar-usage-menu'));
  await press(limitsItem());
  await waitFor(() => limitsPanel());
}

const groupLabels = () =>
  [...document.querySelectorAll('.usage-limits-menu [data-usage-limit-group]')].map((node) =>
    [...node.querySelectorAll('.row-overflow-label, .row-overflow-value')].map(text).join(' · ')
  );

test('Visible limits › lists every provider as a submenu item; a provider › lists its rows, all shown', async (t) => {
  await mountPanel(t);
  assert.deepEqual(meterLabels('antigravity-acp'), ['5H GEMINI', '7D GEMINI', '5H CLAUDE/GPT', '7D CLAUDE/GPT']);
  await press(document.querySelector('.sidebar-usage-menu'));
  assert.equal(document.querySelectorAll('.usage-menu [data-usage-row]').length, 0, 'no rows inline in the menu');
  assert.equal(text(limitsItem()), 'Visible limits');
  assert.equal(limitsItem().getAttribute('aria-haspopup'), 'menu');
  await press(limitsItem());
  await waitFor(() => limitsPanel());
  assert.equal(limitsItem().getAttribute('aria-expanded'), 'true');
  assert.deepEqual(groupLabels(), ['Codex', 'Claude', 'Antigravity ACP']);
  assert.ok(
    [...limitsPanel().querySelectorAll('[data-usage-limit-group]')].every(
      (node) => node.getAttribute('aria-haspopup') === 'menu'
    )
  );
  assert.equal(rowItems().length, 0, 'no provider is open yet');

  await press(groupItem('antigravity'));
  assert.equal(groupItem('antigravity').getAttribute('aria-expanded'), 'true');
  assert.equal(rowsPanel().getAttribute('aria-label'), 'Antigravity ACP');
  // The roster's plain 5H/7D are the dashboard's 5H/7D GEMINI rows: one item each.
  await waitFor(() => rowItems().length === 4);
  assert.deepEqual(rowItems().map(text), ['5H GEMINI', '7D GEMINI', '5H CLAUDE/GPT', '7D CLAUDE/GPT']);
  assert.deepEqual(
    rowItems().map((item) => item.getAttribute('aria-label')),
    [
      'Antigravity ACP 5H GEMINI',
      'Antigravity ACP 7D GEMINI',
      'Antigravity ACP 5H CLAUDE/GPT',
      'Antigravity ACP 7D CLAUDE/GPT',
    ]
  );
  assert.ok(rowItems().every((item) => item.getAttribute('aria-checked') === 'true'));
});

test('a hidden row leaves the panel collapsed and expanded, its group counts it, stale keys change nothing', async (t) => {
  const toggled = [];
  const hiddenRows = ['antigravity:5H', 'antigravity:5H CLAUDE/GPT', 'claude:5H', 'removed-provider:7D', 'codex:1H'];
  const render = await mountPanel(t, { hiddenRows, onToggleRow: (key) => toggled.push(key) });
  assert.deepEqual(meterLabels('antigravity-acp'), ['7D GEMINI', '7D CLAUDE/GPT']);
  assert.deepEqual(meterLabels('codex'), ['5H', '7D']);
  assert.deepEqual(meterLabels('claude'), ['7D']);

  await openLimits();
  assert.deepEqual(groupLabels(), ['Codex', 'Claude · 1 hidden', 'Antigravity ACP · 2 hidden']);
  await press(groupItem('antigravity'));
  const item = rowItems().find((node) => node.getAttribute('data-usage-row') === 'antigravity:5H CLAUDE/GPT');
  assert.deepEqual(
    rowItems().map((node) => node.getAttribute('aria-checked')),
    ['false', 'true', 'false', 'true']
  );
  await press(item);
  assert.deepEqual(toggled, ['antigravity:5H CLAUDE/GPT']);

  // Every account leaves the hidden row out, the Gemini 5H included though the roster names it plain 5H.
  await render({ accountsExpanded: true });
  await waitFor(
    () => document.querySelectorAll('[data-usage-provider="antigravity-acp"] .sidebar-usage-account').length === 2
  );
  for (const provider of ['antigravity-acp', 'claude']) {
    for (const account of document.querySelectorAll(`[data-usage-provider="${provider}"] .sidebar-usage-account`)) {
      const labels = [...account.querySelectorAll('.sidebar-usage-meter > small')].map(text);
      assert.deepEqual(labels, provider === 'claude' ? ['7D'] : ['7D', '7D CLAUDE/GPT']);
    }
  }
});

test('a hidden Antigravity row stays hidden while the ACP entry folds into the OAuth one and back', async (t) => {
  const folded = {
    rows: [
      { id: 'antigravity-oauth', authenticated: true, windows: antigravityWindows },
      { id: 'acp-antigravity', authenticated: true, sameQuotaAs: 'antigravity-oauth', windows: antigravityWindows },
    ],
  };
  await mountPanel(t, { hiddenRows: ['antigravity:7D CLAUDE/GPT'] }, folded);
  assert.equal(document.querySelector('[data-usage-provider="antigravity-acp"]'), null);
  assert.deepEqual(meterLabels('antigravity'), ['5H GEMINI', '7D GEMINI', '5H CLAUDE/GPT']);
  await act(async () => publishUsageDashboard(dashboard));
  assert.deepEqual(meterLabels('antigravity-acp'), ['5H GEMINI', '7D GEMINI', '5H CLAUDE/GPT']);
});

test('Antigravity OAuth and ACP are listed once as Antigravity, with each row of both once', async (t) => {
  const both = {
    rows: [
      {
        id: 'antigravity-oauth',
        authenticated: true,
        windows: [...antigravityWindows, { label: '7D Argon', usedPct: 4 }],
      },
      { id: 'acp-antigravity', authenticated: true, windows: antigravityWindows },
    ],
  };
  const toggled = [];
  await mountPanel(t, { hiddenRows: ['antigravity:5H CLAUDE/GPT'], onToggleRow: (key) => toggled.push(key) }, both);
  await openLimits();
  assert.deepEqual(groupLabels(), ['Antigravity · 1 hidden']);
  await press(groupItem('antigravity'));
  await waitFor(() => rowItems().length === 5);
  assert.deepEqual(rowItems().map(text), ['5H GEMINI', '7D GEMINI', '5H CLAUDE/GPT', '7D CLAUDE/GPT', '7D ARGON']);
  assert.equal(rowItems()[0].getAttribute('aria-label'), 'Antigravity 5H GEMINI');
  // The one hidden row leaves both providers' meters.
  assert.deepEqual(meterLabels('antigravity'), ['5H GEMINI', '7D GEMINI', '7D CLAUDE/GPT', '7D ARGON']);
  assert.deepEqual(meterLabels('antigravity-acp'), ['5H GEMINI', '7D GEMINI', '7D CLAUDE/GPT']);
  await press(rowItems()[4]);
  assert.deepEqual(toggled, ['antigravity:7D ARGON']);
});

test('keyboard: Right and Left walk through both levels and focus returns to each opener', async (t) => {
  await mountPanel(t);
  await press(document.querySelector('.sidebar-usage-menu'));
  const key = (target, name) =>
    act(async () => target.dispatchEvent(new window.KeyboardEvent('keydown', { key: name, bubbles: true })));
  limitsItem().focus();
  await key(limitsItem(), 'ArrowRight');
  await waitFor(() => document.activeElement === groupItem('codex'));
  await key(document.activeElement, 'ArrowDown');
  assert.equal(document.activeElement, groupItem('claude'));
  await key(document.activeElement, 'End');
  assert.equal(document.activeElement, groupItem('antigravity'));
  await key(document.activeElement, 'ArrowRight');
  await waitFor(() => document.activeElement === rowItems()[0]);
  await key(document.activeElement, 'ArrowDown');
  assert.equal(document.activeElement, rowItems()[1]);

  await key(document.activeElement, 'ArrowLeft');
  await waitFor(() => rowsPanel() === null && document.activeElement === groupItem('antigravity'));
  assert.ok(limitsPanel(), 'the provider list stays open');
  await key(document.activeElement, 'ArrowLeft');
  await waitFor(() => limitsPanel() === null && document.activeElement === limitsItem());
  assert.ok(document.querySelector('.usage-menu'), 'the menu stays open');

  // Escape steps back one level at a time.
  await key(limitsItem(), 'ArrowRight');
  await waitFor(() => document.activeElement === groupItem('codex'));
  await key(document.activeElement, 'ArrowRight');
  await waitFor(() => rowsPanel()?.contains(document.activeElement));
  await key(document, 'Escape');
  await waitFor(() => rowsPanel() === null && document.activeElement === groupItem('codex'));
  await key(document, 'Escape');
  await waitFor(() => limitsPanel() === null && document.activeElement === limitsItem());
  assert.ok(document.querySelector('.usage-menu'));
});

async function mountRail(t) {
  const { root } = installDom(t);
  Object.defineProperty(window.HTMLElement.prototype, 'clientHeight', { configurable: true, get: () => 2000 });
  const settings = { usagePinned: true };
  window.mixdogDesktop = {
    readActivityRailPins: async () => null,
    subscribeActivityRailPins: () => () => {},
    readSettings: async () => ({ ...settings }),
    updateSetting: async (key, value) => {
      settings[key] = value;
      return { ...settings };
    },
  };
  publishUsageDashboard(dashboard);
  const props = {
    settingsOpen: false,
    onOpenSettings() {},
    usageApi,
    navigationItems: [],
    activeNavigationId: null,
    onSelectNavigation() {},
  };
  const render = () => act(async () => root.render(React.createElement(ActivityRail, props)));
  await render();
  return { root, render };
}

async function openRailLimits() {
  await press(document.querySelector('.sidebar-usage-toggle'));
  await waitFor(() => document.querySelector('.sidebar-usage-menu'));
  await openLimits();
  await press(groupItem('antigravity'));
  await waitFor(() => rowItems().length === 4);
}

test('unchecking a row hides it, keeps the rail pins, and is restored after a remount', async (t) => {
  const { root, render } = await mountRail(t);
  const pins = () =>
    [...document.querySelectorAll('[data-usage-pin]')].map((node) => node.getAttribute('data-usage-pin'));
  await waitFor(() => pins().length === 3);
  await openRailLimits();
  const key = 'antigravity:7D';
  await press(rowItems().find((node) => node.getAttribute('data-usage-row') === key));
  assert.deepEqual(meterLabels('antigravity-acp'), ['5H GEMINI', '5H CLAUDE/GPT', '7D CLAUDE/GPT']);
  assert.deepEqual(JSON.parse(window.localStorage.getItem(PREFS_KEY)).hidden, [key]);
  assert.deepEqual(pins(), ['codex', 'claude', 'antigravity-acp']);

  await act(async () => root.render(null));
  await render();
  await waitFor(() => pins().length === 3);
  await openRailLimits();
  assert.deepEqual(meterLabels('antigravity-acp'), ['5H GEMINI', '5H CLAUDE/GPT', '7D CLAUDE/GPT']);
  const restored = rowItems().find((node) => node.getAttribute('data-usage-row') === key);
  assert.equal(restored.getAttribute('aria-checked'), 'false');
  await press(restored);
  assert.deepEqual(JSON.parse(window.localStorage.getItem(PREFS_KEY)).hidden, []);
  assert.equal(meterLabels('antigravity-acp').length, 4);
});

test('stored hidden rows that are not strings are dropped on read', async (t) => {
  installDom(t);
  window.localStorage.setItem(PREFS_KEY, JSON.stringify({ hidden: ['codex:5H', 3, null, { a: 1 }] }));
  const { readRailPrefs } = await import('./use-usage-rail-pin.ts');
  assert.deepEqual(readRailPrefs().hidden, ['codex:5H']);
  window.localStorage.setItem(PREFS_KEY, JSON.stringify({ pinned: false }));
  assert.deepEqual(readRailPrefs().hidden, []);
});
