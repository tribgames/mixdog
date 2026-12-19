import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

test('the usage flyout waits behind the delayed loader, then remembers its roster height for the next wait', async (t) => {
  const { dom } = installTestDom(t, {
    html: '<!doctype html><html><body><main></main></body></html>',
    jsdom: { url: 'https://mixdog.test/' },
    expose: ['HTMLElement'],
  });
  globalThis.ResizeObserver = class {
    observe() {}
    disconnect() {}
  };
  t.after(() => {
    delete globalThis.ResizeObserver;
  });
  Object.defineProperty(dom.window.HTMLElement.prototype, 'offsetHeight', {
    configurable: true,
    get() {
      return this.classList.contains('sidebar-usage-content') ? 240 : 0;
    },
  });
  const { createRoot } = await import('react-dom/client');
  const { SidebarUsage } = await import('./SidebarUsage.tsx');
  const { publishUsageDashboard } = await import('./usage-dashboard-store.ts');
  const root = createRoot(document.querySelector('main'));
  const api = { invokeCapability: () => new Promise(() => {}) };
  const render = () => act(async () => root.render(React.createElement(SidebarUsage, { api })));

  await render();
  const gate = () => document.querySelector('.sidebar-usage > .pane-surface-gate');
  assert.equal(gate().dataset.ready, 'false');
  assert.ok(gate().querySelector(':scope > .desktop-loading-surface--delayed'), 'a fast load never shows its loader');
  assert.equal(document.querySelector('.initial-surface'), null, 'no undelayed placeholder');

  await act(async () =>
    publishUsageDashboard({ rows: [{ id: 'openai-oauth', group: 'oauth', authenticated: true, windows: [] }] })
  );
  assert.equal(gate().dataset.ready, 'true');
  await render();
  assert.equal(
    document.querySelector('.sidebar-usage').style.getPropertyValue('--sidebar-usage-reserved-height'),
    '240px',
    'a later wait holds the drawn roster height, not a fixed one'
  );
  await act(async () => root.unmount());
});
