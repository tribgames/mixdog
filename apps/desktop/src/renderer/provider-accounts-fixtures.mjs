import { readFileSync } from 'node:fs';
import { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { _runIdleReclaimForTest } from './idle-reclaim.ts';
import { ProviderAccountsList } from './ProviderAccountsList.tsx';
import { OAuthControl, ProvidersPanel } from './settings/provider-panel.tsx';
import { SidebarUsage, usagePinEntries } from './SidebarUsage.tsx';
import { getUsageDashboardSnapshot, publishUsageDashboard } from './usage-dashboard-store.ts';
import { PROVIDER_ACCOUNTS_CHANGED, useUsageAccountPools } from './usage-account-pools.ts';
import { filterConfiguredModels } from './model-catalog.tsx';
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
function harness(t) {
  const { dom, root } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    jsdom: { url: 'https://mixdog.test/' },
    expose: ['HTMLElement'],
    actEnvironment: false,
    rootId: 'root',
  });
  globalThis.ResizeObserver = class {
    observe() {}
    disconnect() {}
  };
  t.after(async () => {
    await act(async () => root.unmount());
    dom.window.close();
  });
  return async (element) => act(async () => root.render(element));
}
function inlineAccountsFixture() {
  const state = {
    pool: {
      selectedId: 'a',
      auto: true,
      accounts: ['a', 'b', 'c'].map((id) => ({
        id,
        label: id,
        authenticated: true,
        usage: { windows: [{ usedPct: 12 }] },
      })),
    },
    writes: [],
  };
  const api = {
    async invokeCapability({ capability, args }) {
      if (capability === 'getUsageDashboard') return { value: { rows: [] } };
      if (capability === 'updateProviderAccounts') {
        state.writes.push(args[1]);
        if (args[1].order)
          state.pool = {
            ...state.pool,
            accounts: args[1].order.map((id) => state.pool.accounts.find((row) => row.id === id)),
          };
        else state.pool = { ...state.pool, ...args[1] };
      }
      return { value: structuredClone(state.pool) };
    },
  };
  return { state, api };
}
/** Lays the rendered rows out `height` px apart and counts pointer captures. */
function layoutRows(height) {
  const rect = (top, size) => ({
    x: 0,
    y: top,
    top,
    left: 0,
    bottom: top + size,
    right: 260,
    width: 260,
    height: size,
    toJSON() {
      return {};
    },
  });
  const rows = document.querySelectorAll('.provider-accounts-list > li');
  document.querySelector('.provider-accounts-list').getBoundingClientRect = () => rect(0, height * rows.length);
  rows.forEach((li, i) => {
    li.getBoundingClientRect = () => rect(height * i, height);
  });
  const captures = { taken: 0 };
  window.HTMLElement.prototype.setPointerCapture = () => {
    captures.taken += 1;
  };
  window.HTMLElement.prototype.releasePointerCapture = () => {};
  return captures;
}
// jsdom ships no PointerEvent; a MouseEvent with the pointer fields React
// reads (pointerId, pointerType, isPrimary, button, buttons, clientY) exercises the same handlers.
function pointer(type, clientY, pointerType = 'mouse') {
  const buttons = type === 'pointerup' ? 0 : 1;
  const event = new window.MouseEvent(type, { bubbles: true, cancelable: true, clientY, button: 0, buttons });
  Object.defineProperty(event, 'pointerId', { value: 1 });
  Object.defineProperty(event, 'pointerType', { value: pointerType });
  Object.defineProperty(event, 'isPrimary', { value: true });
  return event;
}
async function press(element, path, pointerType) {
  const [first, ...rest] = path;
  await act(async () => element.dispatchEvent(pointer('pointerdown', first, pointerType)));
  for (const y of rest) await act(async () => element.dispatchEvent(pointer('pointermove', y, pointerType)));
  await act(async () => element.dispatchEvent(pointer('pointerup', path.at(-1), pointerType)));
}
const accountOrder = (state) => state.pool.accounts.map((row) => row.id);

export {
  OAuthControl,
  PROVIDER_ACCOUNTS_CHANGED,
  ProviderAccountsList,
  ProvidersPanel,
  SidebarUsage,
  _runIdleReclaimForTest,
  accountOrder,
  filterConfiguredModels,
  getUsageDashboardSnapshot,
  harness,
  inlineAccountsFixture,
  layoutRows,
  pointer,
  press,
  publishUsageDashboard,
  readFileSync,
  usagePinEntries,
  useUsageAccountPools,
};
