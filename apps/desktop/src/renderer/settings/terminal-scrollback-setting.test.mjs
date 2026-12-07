import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from '../test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Element', 'HTMLElement', 'KeyboardEvent', 'MouseEvent', 'Event', 'navigator'],
});
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);
globalThis.ResizeObserver = window.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};

const { TerminalScrollbackGroup } = await import('./general-panel.tsx');
const { getTerminalScrollback } = await import('../terminal-scrollback-preference.ts');

const STORAGE_KEY = 'mixdog.desktop.terminal-scrollback.v1';

test('Settings › General › Terminal sets the scrollback from the fixed choices, 10,000 lines by default', async () => {
  window.localStorage.removeItem(STORAGE_KEY);
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const setItem = window.Storage.prototype.setItem;
  try {
    await act(async () => root.render(React.createElement(TerminalScrollbackGroup, { pending: null })));
    assert.equal(host.querySelector('h3')?.textContent, 'Terminal');
    const trigger = () => host.querySelector('[role="combobox"]');
    assert.equal(trigger().textContent, '10,000 lines (default)');
    await act(async () => trigger().click());
    const options = () => [...document.querySelectorAll('[role="option"]')];
    assert.deepEqual(
      options().map((option) => option.textContent),
      ['1,000 lines', '5,000 lines', '10,000 lines (default)', '50,000 lines', '100,000 lines']
    );
    await act(async () => options()[3].click());
    assert.equal(getTerminalScrollback(), 50_000);
    assert.equal(trigger().textContent, '50,000 lines');
    assert.equal(host.querySelector('[role="alert"]'), null);

    // A save that fails says so under the group and keeps the previous value.
    window.Storage.prototype.setItem = () => {
      throw new Error('quota');
    };
    await act(async () => trigger().click());
    await act(async () => options()[0].click());
    assert.equal(host.querySelector('[role="alert"]')?.textContent, 'The setting could not be saved.');
    assert.equal(getTerminalScrollback(), 50_000);
    assert.equal(trigger().textContent, '50,000 lines');
  } finally {
    window.Storage.prototype.setItem = setItem;
    window.localStorage.removeItem(STORAGE_KEY);
    await act(async () => root.unmount());
    host.remove();
  }
});
