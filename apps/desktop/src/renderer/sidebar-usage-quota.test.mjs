import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { press } from './test-support/pointer-press.mjs';
import { installTestDom } from './test-support/test-dom.mjs';
import { SidebarUsage, usagePinEntries } from './SidebarUsage.tsx';
import { supportsProviderAccounts, useUsageAccountPools } from './usage-account-pools.ts';
import { usagePinAccountEntries, usagePinRosterFromSetup } from './usage-pin-entries.ts';
import {
  applyAccountUsageWindows,
  publishUsageDashboard,
  refreshUsageDashboardAfterAuth,
  USAGE_RESET_FOLLOWUP_DELAYS_MS as RESET_FOLLOWUPS,
  USAGE_RESET_SETTLE_DELAY_MS as RESET_SETTLE,
} from './usage-dashboard-store.ts';

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const NOW = 1_700_000_000_000;
const HOUR = 3_600_000;
const DAY = 86_400_000;

const dashboard = (windows) => ({ rows: [{ id: 'antigravity-oauth', group: 'oauth', authenticated: true, windows }] });

const pinPercent = (windows) => usagePinEntries(dashboard(windows))[0]?.percent ?? null;
// The drawn bars in the default long mode: the long window only.
const pinBars = (windows) =>
  (usagePinEntries(dashboard(windows), 'long')[0]?.bars ?? []).map((bar) => [bar.label, bar.percent]);

test('Antigravity pins weekly 7D as the bar and its figure, independent of order', () => {
  const windows = [
    { label: '5H', usedPct: 90, resetAt: NOW + 4 * HOUR, source: 'antigravity-quota' },
    { label: '7D', usedPct: 20, resetAt: NOW + 3 * DAY, source: 'antigravity-quota' },
  ];
  for (const ordered of [windows, [...windows].reverse()]) {
    assert.deepEqual(pinBars(ordered), [['7D', 20]]);
    assert.equal(pinPercent(ordered), 20);
  }
});

test('exhausted weekly usage is pinned; missing weekly data is never invented; known zero stays visible', () => {
  const exhausted = [
    { label: '5H', usedPct: 4, resetAt: NOW + HOUR },
    { label: '7D', usedPct: 100, resetAt: NOW + DAY },
  ];
  assert.deepEqual(pinBars(exhausted), [['7D', 100]]);
  assert.equal(pinPercent(exhausted), 100);
  const missing = [
    { label: '5H', usedPct: 4 },
    { label: '7D', usedPct: null },
  ];
  assert.deepEqual(pinBars(missing), [['5H', 4]]);
  assert.equal(pinPercent(missing), 4);
  assert.equal(pinPercent([{ label: '5H', usedPct: 4 }]), 4);
  const zero = [
    { label: '5H', usedPct: 40 },
    { label: '7D', usedPct: 0 },
  ];
  assert.deepEqual(pinBars(zero), [['7D', 0]]);
  assert.equal(pinPercent(zero), 0);
  assert.equal(pinPercent([]), null);
  const many = [
    { label: 'FLASH', usedPct: 80 },
    { label: 'PRO', usedPct: 90 },
    { label: '5H', usedPct: 4 },
    { label: '7D', usedPct: 12 },
  ];
  assert.deepEqual(pinBars(many), [['7D', 12]]);
  assert.equal(pinPercent(many), 12);
});

test('the Antigravity agent is an entry of its own beside the OAuth one, each with its own windows', () => {
  const oauth = {
    id: 'antigravity-oauth',
    label: 'Antigravity OAuth',
    group: 'oauth',
    authenticated: true,
    windows: [{ label: '7D', usedPct: 20 }],
  };
  // mixdog-app-server-daemon acp_usage.rs: the agent's reading comes from its CLI preset; the official server
  // reports none. Either preset's row is the one agent's entry.
  const cli = {
    id: 'acp-antigravity-cli',
    label: 'Antigravity',
    group: 'acp',
    authenticated: true,
    windows: [{ label: '7D', usedPct: 60 }],
  };
  const shown = (rows) => usagePinEntries({ rows }).map((entry) => [entry.key, entry.label, entry.percent]);
  assert.deepEqual(shown([cli]), [['antigravity-acp', 'Antigravity ACP', 60]]);
  assert.deepEqual(shown([{ ...cli, id: 'acp-antigravity' }]), [['antigravity-acp', 'Antigravity ACP', 60]]);
  assert.deepEqual(shown([cli, oauth]), [
    ['antigravity', 'Antigravity OAuth', 20],
    ['antigravity-acp', 'Antigravity ACP', 60],
  ]);
  assert.deepEqual(shown([oauth]), [['antigravity', 'Antigravity OAuth', 20]]);
});

test('Antigravity ACP roster and multi-account expansion load canonical acp-antigravity through useUsageAccountPools and resolve legacy CLI rows', async (t) => {
  assert.equal(supportsProviderAccounts('acp-antigravity'), true);
  assert.equal(supportsProviderAccounts('openai-oauth'), true);
  assert.equal(supportsProviderAccounts('openai'), false);

  const roster = usagePinRosterFromSetup({
    oauth: [
      { id: 'antigravity-oauth', authenticated: true },
      { id: 'acp-antigravity', authenticated: true },
    ],
    api: [],
  });
  assert.deepEqual(roster, [
    { key: 'antigravity', bars: 1 },
    { key: 'antigravity-acp', bars: 1 },
  ]);

  const { root } = installTestDom(t, { expose: ['HTMLElement', 'Node', 'Element'], rootId: 'root' });
  const requested = [];
  const api = {
    async invokeCapability({ capability, args }) {
      assert.equal(capability, 'getProviderAccounts');
      requested.push(args[0]);
      return {
        value: {
          selectedId: 'acct-1',
          accounts: [
            {
              id: 'acct-1',
              label: 'Work',
              email: 'work@mixdog.test',
              usage: { windows: [{ label: '7D', usedPct: 35 }] },
            },
            {
              id: 'acct-2',
              label: 'Personal',
              email: 'personal@mixdog.test',
              usage: { windows: [{ label: '7D', usedPct: 75 }] },
            },
          ],
        },
      };
    },
  };
  let loadedPools = new Map();
  function PoolProbe() {
    loadedPools = useUsageAccountPools(api, ['acp-antigravity', 'openai'], true);
    return null;
  }
  await act(async () => root.render(React.createElement(PoolProbe)));
  await act(async () => {});
  assert.deepEqual(requested, ['acp-antigravity']);
  assert.equal(loadedPools.get('acp-antigravity')?.accounts.length, 2);

  for (const rowId of ['acp-antigravity', 'acp-antigravity-cli']) {
    const entries = usagePinEntries({
      rows: [
        {
          id: rowId,
          label: 'Antigravity ACP',
          group: 'oauth',
          authenticated: true,
          windows: [{ label: '7D', usedPct: 35 }],
        },
      ],
    });
    assert.deepEqual(
      entries.map((entry) => [entry.key, entry.provider, entry.percent]),
      [['antigravity-acp', 'acp-antigravity', 35]]
    );
    const expanded = usagePinAccountEntries(entries, loadedPools, 'long');
    assert.deepEqual(
      expanded.map((entry) => [entry.key, entry.provider, entry.percent, entry.accountIndex, entry.accountSelected]),
      [
        ['antigravity-acp:acct-1', 'acp-antigravity', 35, 1, true],
        ['antigravity-acp:acct-2', 'acp-antigravity', 75, 2, false],
      ]
    );
  }
});

test('an agent row whose quota a provider row shows is listed once, under that provider', async (t) => {
  const rows = [
    { id: 'antigravity-oauth', group: 'oauth', authenticated: true, windows: [{ label: '7D', usedPct: 20 }] },
    {
      id: 'acp-antigravity-cli',
      label: 'Antigravity',
      group: 'acp',
      authenticated: true,
      sameQuotaAs: 'antigravity-oauth',
      windows: [{ label: '7D', usedPct: 20 }],
    },
  ];
  assert.deepEqual(
    usagePinEntries({ rows }).map((entry) => entry.key),
    ['antigravity']
  );
  await renderUsage(t, []);
  await act(async () => publishUsageDashboard({ rows }));
  assert.deepEqual(
    [...document.querySelectorAll('.sidebar-usage-row')].map((row) => row.dataset.usageProvider),
    ['antigravity']
  );
});

test('Grok usage is not borrowed by Muse Code or MiMo', () => {
  const grokOnly = usagePinEntries({
    rows: [
      { id: 'grok-oauth', group: 'oauth', authenticated: true, windows: [{ label: 'W', usedPct: 1 }] },
      { id: 'muse-code-oauth', group: 'oauth', authenticated: false, windows: [] },
      { id: 'mimo-oauth', group: 'oauth', authenticated: false, windows: [] },
    ],
  });
  assert.deepEqual(
    grokOnly.map((entry) => entry.provider),
    ['grok-oauth']
  );
  const muse = usagePinEntries({
    rows: [{ id: 'muse-code-oauth', group: 'oauth', authenticated: true, windows: [{ label: 'W', usedPct: 7 }] }],
  });
  assert.deepEqual(
    muse.map((entry) => [entry.provider, entry.percent]),
    [['muse-code-oauth', 7]]
  );
});

test('Grok, Muse Code and MiMo together each show their own quota', () => {
  const entries = usagePinEntries({
    rows: [
      { id: 'mimo-oauth', group: 'oauth', authenticated: true, windows: [{ label: 'W', usedPct: 30 }] },
      { id: 'muse-code-oauth', group: 'oauth', authenticated: true, windows: [{ label: 'W', usedPct: 20 }] },
      { id: 'grok-oauth', group: 'oauth', authenticated: true, windows: [{ label: 'W', usedPct: 10 }] },
    ],
  });
  assert.deepEqual(
    entries.map((entry) => [entry.key, entry.provider, entry.percent]),
    [
      ['grok', 'grok-oauth', 10],
      ['muse-code', 'muse-code-oauth', 20],
      ['mimo', 'mimo-oauth', 30],
    ]
  );
});

test('other providers retain their existing quota-window selection', () => {
  const entries = usagePinEntries({
    rows: [
      {
        id: 'openai-oauth',
        group: 'oauth',
        windows: [
          { label: '5H', usedPct: 90 },
          { label: '7D', usedPct: 20 },
        ],
      },
      {
        id: 'cursor-oauth',
        group: 'oauth',
        windows: [
          { label: 'Basic', usedPct: 10 },
          { label: 'API', usedPct: 50 },
        ],
      },
    ],
  });
  assert.deepEqual(
    entries.map(({ key, percent, bars }) => [key, percent, bars.map((bar) => bar.label)]),
    [
      ['codex', 20, ['7D']],
      ['cursor', 10, ['Basic']],
    ]
  );
});

async function renderUsage(t, windows, props = {}) {
  const now = Date.now;
  Date.now = () => NOW;
  const { dom } = installTestDom(null, {
    html: '<!doctype html><html><body><main></main></body></html>',
    jsdom: { url: 'https://mixdog.test/' },
    expose: ['HTMLElement'],
    actEnvironment: false,
  });
  globalThis.ResizeObserver = class {
    observe() {}
    disconnect() {}
  };
  const root = createRoot(document.querySelector('main'));
  t.after(async () => {
    Date.now = now;
    await act(async () => root.unmount());
    dom.window.close();
  });
  publishUsageDashboard(dashboard(windows));
  const api = {
    async invokeCapability() {
      return { value: { selectedId: 'a', auto: true, accounts: [] } };
    },
  };
  await act(async () => root.render(React.createElement(SidebarUsage, { api, ...props })));
  return { root, api };
}

function meterRows() {
  return [...document.querySelectorAll('[data-usage-provider="antigravity"] .sidebar-usage-meter')].map((row) => [
    row.querySelector('small').textContent,
    row.querySelector('b').textContent,
    row.querySelector('em').textContent,
  ]);
}

test('the pin toggle lives in the ··· menu and keeps its toggle action', async (t) => {
  let toggles = 0;
  const props = {
    pinned: false,
    onTogglePin: () => {
      toggles++;
    },
  };
  const { root, api } = await renderUsage(t, [], props);
  assert.equal(document.querySelector('.sidebar-usage-pin'), null);
  const button = document.querySelector('.sidebar-usage-menu');
  assert.equal(button.getAttribute('aria-label'), 'Usage menu');
  await press(button);
  const item = document.querySelector('[role="menuitemcheckbox"]');
  assert.equal(item.getAttribute('aria-checked'), 'false');
  await press(item);
  assert.equal(toggles, 1);
  await act(async () => root.render(React.createElement(SidebarUsage, { api, ...props, pinned: true })));
  assert.equal(document.querySelector('[role="menuitemcheckbox"]').getAttribute('aria-checked'), 'true');
});

test('Antigravity meters show distinct server 5H and 7D usage and reset times', async (t) => {
  await renderUsage(t, [
    { label: '5H', usedPct: 4, resetAt: NOW + 4 * HOUR + 16 * 60_000, source: 'antigravity-quota' },
    { label: '7D', usedPct: 18, resetAt: NOW + 3 * DAY + 2 * HOUR, source: 'antigravity-quota' },
  ]);
  assert.deepEqual(meterRows(), [
    ['5H', '4%', 'Resets in 4h 16m'],
    ['7D', '18%', 'Resets in 3d 02h'],
  ]);
});

test('Antigravity meters never invent a missing weekly window', async (t) => {
  await renderUsage(t, [
    { label: '5H', usedPct: 4, resetAt: NOW + 4 * HOUR + 16 * 60_000, source: 'antigravity-quota' },
  ]);
  assert.deepEqual(meterRows(), [['5H', '4%', 'Resets in 4h 16m']]);
});

function connectedRowText() {
  const row = document.querySelector('[data-usage-provider="antigravity"]');
  return {
    state: row?.querySelector('.sidebar-usage-line small')?.textContent ?? null,
    meters: [...(row?.querySelectorAll('.sidebar-usage-meter-empty small') ?? [])].map((node) => node.textContent),
  };
}

test('a connected provider without quota windows reads as connected with no current window', async (t) => {
  await renderUsage(t, []);
  assert.deepEqual(connectedRowText(), { state: 'Connected', meters: ['No usage limits to show'] });
});

test('a connected provider still checking its quota shows only the usage loader', async (t) => {
  await renderUsage(t, [{ label: '5H', usedPct: 4 }]);
  // An account switch with no recorded usage keeps the provider and marks it checking.
  await act(async () => applyAccountUsageWindows('antigravity-oauth', []));
  assert.deepEqual(connectedRowText(), { state: null, meters: ['Loading usage…'] });
});

test('Antigravity meters keep reset presentation and never invent a weekly percentage', async (t) => {
  await renderUsage(t, [
    { label: '5H', usedPct: 100, resetAt: NOW - 1_000, source: 'antigravity-quota' },
    { label: '7D', usedPct: null, resetAt: NOW + 3 * DAY + 2 * HOUR, source: 'antigravity-quota' },
  ]);
  assert.deepEqual(meterRows(), [
    ['5H', '—', '—'],
    ['7D', '—', 'Resets in 3d 02h'],
  ]);
});

function installManualClock(win, initialNow) {
  let now = initialNow;
  let nextId = 1;
  const timers = new Map();
  const realDateNow = Date.now;
  Date.now = () => now;
  win.setTimeout = (fn, delay = 0) => {
    const id = nextId++;
    timers.set(id, { fn, at: now + Math.max(0, Number(delay) || 0) });
    return id;
  };
  win.clearTimeout = (id) => {
    timers.delete(id);
  };
  const settle = async () => {
    for (let i = 0; i < 6; i += 1) await Promise.resolve();
  };
  return {
    get now() {
      return now;
    },
    async advance(ms) {
      const target = now + ms;
      while (true) {
        let next = null;
        for (const [id, entry] of timers) {
          if (entry.at <= target && (!next || entry.at < next.entry.at)) next = { id, entry };
        }
        if (!next) break;
        timers.delete(next.id);
        now = next.entry.at;
        await act(async () => {
          next.entry.fn();
          await settle();
        });
      }
      now = target;
      await act(async () => {
        await settle();
      });
    },
    restore() {
      timers.clear();
      Date.now = realDateNow;
    },
  };
}

function providerMeterRows(providerKey) {
  return [...document.querySelectorAll(`[data-usage-provider="${providerKey}"] .sidebar-usage-meter`)].map((row) => [
    row.querySelector('small').textContent,
    row.querySelector('b').textContent,
    row.querySelector('em').textContent,
  ]);
}

test('SidebarUsage isolates aligned reset failure from another providers reauth verification', async (t) => {
  const { dom } = installTestDom(null, {
    html: '<!doctype html><html><body><main></main></body></html>',
    jsdom: { url: 'https://mixdog.test/' },
    expose: ['HTMLElement'],
    actEnvironment: false,
  });
  globalThis.ResizeObserver = class {
    observe() {}
    disconnect() {}
  };
  const clock = installManualClock(dom.window, NOW);
  const root = createRoot(document.querySelector('main'));
  t.after(async () => {
    await act(async () => root.unmount());
    clock.restore();
    dom.window.close();
  });

  const sharedReset = NOW + 10_000;
  const staleBoth = () => ({
    rows: [
      {
        id: 'openai-oauth',
        group: 'oauth',
        authenticated: true,
        windows: [{ label: '5H', usedPct: 100, resetAt: sharedReset }],
      },
      {
        id: 'anthropic-oauth',
        group: 'oauth',
        authenticated: true,
        windows: [{ label: '5H', usedPct: 100, resetAt: sharedReset }],
      },
    ],
  });
  publishUsageDashboard(staleBoth());
  const api = {
    async readCapabilities() {
      return [{ ok: true, value: staleBoth() }];
    },
    async invokeCapability() {
      return { value: { selectedId: 'a', auto: true, accounts: [] } };
    },
  };

  await act(async () => root.render(React.createElement(SidebarUsage, { api })));
  await clock.advance(10_000 + RESET_SETTLE);
  for (const delay of RESET_FOLLOWUPS) {
    await clock.advance(delay);
  }
  assert.deepEqual(providerMeterRows('codex'), [['5H', '—', '—']]);
  assert.deepEqual(providerMeterRows('claude'), [['5H', '—', '—']]);

  await act(async () => {
    await refreshUsageDashboardAfterAuth(api, ['anthropic-oauth']);
  });
  assert.deepEqual(providerMeterRows('claude'), [['5H', '0%', '—']]);
  assert.deepEqual(providerMeterRows('codex'), [['5H', '—', '—']]);
});

test('SidebarUsage arms the reset clock tick for a future window while an elapsed window is verifying', async (t) => {
  const { dom } = installTestDom(null, {
    html: '<!doctype html><html><body><main></main></body></html>',
    jsdom: { url: 'https://mixdog.test/' },
    expose: ['HTMLElement'],
    actEnvironment: false,
  });
  globalThis.ResizeObserver = class {
    observe() {}
    disconnect() {}
  };
  const clock = installManualClock(dom.window, NOW);
  const root = createRoot(document.querySelector('main'));
  t.after(async () => {
    await act(async () => root.unmount());
    clock.restore();
    dom.window.close();
  });

  const reset5h = NOW + 10_000;
  const reset7d = NOW + 15_000;
  const staleFrame = () => ({
    rows: [
      {
        id: 'openai-oauth',
        group: 'oauth',
        authenticated: true,
        windows: [
          { label: '5H', usedPct: 100, resetAt: reset5h },
          { label: '7D', usedPct: 80, resetAt: reset7d },
        ],
      },
    ],
  });
  publishUsageDashboard(staleFrame());
  let reads = 0;
  const api = {
    async readCapabilities() {
      reads += 1;
      return [{ ok: true, value: staleFrame() }];
    },
    async invokeCapability() {
      return { value: { selectedId: 'a', auto: true, accounts: [] } };
    },
  };

  await act(async () => root.render(React.createElement(SidebarUsage, { api })));
  // t=12s: 5H settle runs and echoes elapsed 5H, putting 5H in verifying while 7D is still future (+3s away).
  await clock.advance(10_000 + RESET_SETTLE);
  assert.equal(reads, 1);
  assert.deepEqual(providerMeterRows('codex'), [
    ['5H', '0%', '—'],
    ['7D', '80%', 'Resets in 1m'],
  ]);

  // t=15.025s: before any follow-up refresh fires (t=17s), the sidebar clock tick must flip 7D to assumed-reset.
  await clock.advance(3_025);
  assert.equal(reads, 1);
  assert.deepEqual(providerMeterRows('codex'), [
    ['5H', '0%', '—'],
    ['7D', '0%', '—'],
  ]);
});
