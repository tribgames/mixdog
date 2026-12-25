import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { root } = installTestDom(null, {
  rootId: 'root',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Element', 'HTMLElement', 'KeyboardEvent', 'MouseEvent', 'Event', 'navigator'],
});
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
globalThis.ResizeObserver = window.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};

const { DisplayPanel } = await import('./general-panel.tsx');
const { getLinkOpenPlace, setLinkOpenPlace } = await import('../link-open-place-preference.ts');

test('Settings › Display says it asks until a place is chosen, then offers the two places', async () => {
  await act(async () => root.render(React.createElement(DisplayPanel, { data: {}, pending: null })));
  const trigger = () => document.querySelector('[role="combobox"][aria-label="Open links and files with"]');
  const options = () => [...document.querySelectorAll('[role="option"]')];
  assert.equal(trigger().textContent, 'Ask only the first time');
  await act(async () => trigger().click());
  await act(async () =>
    options()
      .find((option) => option.textContent === 'Default app')
      .click()
  );
  assert.equal(getLinkOpenPlace(), 'default-app');
  assert.equal(trigger().textContent, 'Default app');
  await act(async () => trigger().click());
  assert.deepEqual(
    options().map((option) => option.textContent),
    ['Mixdog', 'Default app']
  );
  await act(async () => setLinkOpenPlace('inside'));
  assert.equal(trigger().textContent, 'Mixdog', 'a choice made in a link’s menu shows here at once');
  await act(async () => root.unmount());
});
