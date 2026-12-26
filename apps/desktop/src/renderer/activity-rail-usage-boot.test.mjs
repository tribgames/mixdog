import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { ActivityRail } from './ActivityRail.tsx';
import { _resetStartupReadsForTest, holdStartupReads, releaseStartupReads } from './startup-reads.ts';
import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';
import { USAGE_DASHBOARD_CACHE_KEY } from './usage-dashboard-store.ts';

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const CACHED = {
  rows: [{ id: 'anthropic-oauth', group: 'oauth', authenticated: true, windows: [{ label: 'W', usedPct: 41 }] }],
};

/** A rail launched with startup reads held, as the renderer entry holds them; `reads` lists every capability asked. */
async function launchRail(t, { pinned }) {
  const { root } = installTestDom(t, { expose: ['HTMLElement', 'Node', 'Element'], rootId: 'root' });
  Object.defineProperty(window.HTMLElement.prototype, 'clientHeight', { configurable: true, get: () => 2000 });
  globalThis.ResizeObserver = class {
    observe() {}
    disconnect() {}
  };
  window.localStorage.setItem(USAGE_DASHBOARD_CACHE_KEY, JSON.stringify(CACHED));
  window.localStorage.setItem('mixdog.desktop.usage-rail-prefs.v2', JSON.stringify({ pinned }));
  const reads = [];
  const answer = async (requests) =>
    requests.map(({ capability }) => {
      // Whether statistics are offered is asked once the app has started, whatever the meter shows.
      if (capability !== 'getSharedStats') reads.push(capability);
      return { ok: true, value: capability === 'getUsageDashboard' ? CACHED : null };
    });
  window.mixdogDesktop = {
    readActivityRailPins: async () => null,
    subscribeActivityRailPins: () => () => {},
    readSettings: async () => ({ usagePinned: pinned }),
    updateSetting: async () => ({}),
    readCapabilities: answer,
  };
  _resetStartupReadsForTest();
  holdStartupReads();
  t.after(() => _resetStartupReadsForTest());
  const props = {
    settingsOpen: false,
    onOpenSettings() {},
    usageApi: { readCapabilities: answer },
    navigationItems: [],
    activeNavigationIds: [],
    onSelectNavigation() {},
  };
  await act(async () => root.render(React.createElement(ActivityRail, props)));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  return { reads, root };
}

test('a pinned meter paints its cached rows at boot and reads usage only after the conversation is shown', async (t) => {
  const { reads } = await launchRail(t, { pinned: true });
  assert.ok(document.querySelector('[data-usage-pin="claude"]'), 'the cached row paints at once');
  assert.deepEqual(reads, [], 'nothing is read while the restored conversation is not yet shown');
  await act(async () => releaseStartupReads());
  await waitFor(() => reads.includes('getUsageDashboard'));
});

test('an unpinned meter reads no usage at boot, nor after the conversation is shown, until the flyout opens', async (t) => {
  const { reads } = await launchRail(t, { pinned: false });
  await act(async () => releaseStartupReads());
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  assert.deepEqual(reads, [], 'no usage dashboard, setup or quota read for a meter that is not shown');
  await act(async () => document.querySelector('.sidebar-usage-toggle').click());
  await waitFor(() => reads.includes('getUsageDashboard'));
});
