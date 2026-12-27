import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { SidebarUsage, usagePinEntries } from './SidebarUsage.tsx';
import { publishUsageDashboard } from './usage-dashboard-store.ts';

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const NOW = 1_700_000_000_000;
const HOUR = 3_600_000;
const DAY = 86_400_000;

const dashboard = (windows) => ({ rows: [{ id: 'antigravity-oauth', group: 'oauth', authenticated: true, windows }] });

const pinPercent = (windows) => usagePinEntries(dashboard(windows))[0]?.percent ?? null;
// The drawn bars in the default long mode: the long window only.
const pinBars = (windows) =>
  (usagePinEntries(dashboard(windows), 'long')[0]?.bars ?? []).map((bar) => [bar.label, bar.percent]);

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

async function renderUsage(t, windows) {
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
  await act(async () => root.render(React.createElement(SidebarUsage, { api })));
}

function meterRows() {
  return [...document.querySelectorAll('[data-usage-provider="antigravity"] .sidebar-usage-meter')].map((row) => [
    row.querySelector('small').textContent,
    row.querySelector('b').textContent,
    row.querySelector('em').textContent,
  ]);
}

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
