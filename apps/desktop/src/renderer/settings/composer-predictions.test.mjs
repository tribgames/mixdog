import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

test('composer predictions are off by default, persist locally, and name the configured Maintainer prerequisite', async (t) => {
  const { window, document, root } = installTestDom(t, {
    rootId: 'root',
    globals: { React },
    expose: ['navigator', 'HTMLElement', 'Element', 'Event', 'localStorage'],
  });
  window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  window.mixdogDesktop = { rendererDiagnostic() {}, setTitleBarDimmed() {} };
  const { DisplayPanel } = await import('./general-panel');
  const preference = await import('../composer-prediction-preference');
  let changes = 0;
  const unsubscribe = preference.subscribeComposerPredictions(() => changes++);
  t.after(unsubscribe);
  const show = () =>
    act(async () =>
      root.render(
        React.createElement(DisplayPanel, {
          api: {},
          data: {},
          snapshot: null,
          pending: '',
          run: async () => ({}),
        })
      )
    );
  await show();
  const toggle = () => document.querySelector('input[aria-label="Composer predictions"]');
  assert.ok(toggle());
  assert.equal(toggle().checked, false);
  assert.equal(preference.getComposerPredictions(), false);
  assert.match(document.body.textContent, /enabled Maintainer model configured in Agents/);
  await act(async () => toggle().click());
  assert.equal(toggle().checked, true);
  assert.equal(window.localStorage.getItem('mixdog.desktop.composer-predictions.v1'), 'on');
  assert.equal(preference.getComposerPredictions(), true);
  await show();
  assert.equal(toggle().checked, true);
  await act(async () => toggle().click());
  assert.equal(preference.getComposerPredictions(), false);
  assert.equal(window.localStorage.getItem('mixdog.desktop.composer-predictions.v1'), 'off');
  assert.equal(changes, 2);
  await act(async () => {
    window.localStorage.setItem('mixdog.desktop.composer-predictions.v1', 'on');
    window.dispatchEvent(new window.StorageEvent('storage', { key: 'mixdog.desktop.composer-predictions.v1' }));
  });
  assert.equal(toggle().checked, true, 'another window’s setting is applied live');
  const storageWrite = t.mock.method(window.Storage.prototype, 'setItem', () => {
    throw new Error('storage unavailable');
  });
  await act(async () => toggle().click());
  assert.equal(toggle().checked, false, 'turning predictions off still works when saving fails');
  assert.match(document.querySelector('[role="alert"]').textContent, /could not be saved/);
  storageWrite.mock.restore();
  await act(async () => preference.setComposerPredictions(false));
});
