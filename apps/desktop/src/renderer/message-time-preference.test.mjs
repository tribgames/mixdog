import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

const { getShowMessageTime, setShowMessageTime, subscribeShowMessageTime } = await import(
  './message-time-preference.ts'
);

test('message timestamp preference defaults to enabled, persists on/off, and notifies subscribers', (t) => {
  const { window } = installTestDom(t, { actEnvironment: false });
  t.after(() => setShowMessageTime(true));
  setShowMessageTime(true);
  assert.equal(getShowMessageTime(), true);

  let changes = 0;
  const unsubscribe = subscribeShowMessageTime(() => {
    changes += 1;
  });
  assert.equal(setShowMessageTime(false), true);
  assert.equal(window.localStorage.getItem('mixdog.desktop.message-time.v1'), 'off');
  assert.equal(getShowMessageTime(), false);

  assert.equal(setShowMessageTime(true), true);
  assert.equal(window.localStorage.getItem('mixdog.desktop.message-time.v1'), 'on');
  assert.equal(getShowMessageTime(), true);

  unsubscribe();
  setShowMessageTime(false);
  assert.equal(changes, 2);

  window.localStorage.setItem('mixdog.desktop.message-time.v1', 'bogus');
  assert.equal(getShowMessageTime(), false);
});

test('DisplayPanel renders and toggles the message timestamps setting', async (t) => {
  const { restore } = installTestDom(null);
  t.after(() => {
    setShowMessageTime(true);
    restore();
  });
  setShowMessageTime(true);

  const { default: React, act } = await import('react');
  const { createRoot } = await import('react-dom/client');
  const { DisplayPanel } = await import('./settings/general-panel.tsx');

  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => {
      root.render(React.createElement(DisplayPanel, { data: {}, pending: false, run: async () => {} }));
    });

    const toggle = host.querySelector('input[type="checkbox"][aria-label="Show message timestamps"]');
    assert.ok(toggle, 'DisplayPanel renders Show message timestamps toggle');
    assert.equal(toggle.checked, true);

    await act(async () => {
      toggle.click();
    });
    assert.equal(getShowMessageTime(), false);
    assert.equal(toggle.checked, false);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});
