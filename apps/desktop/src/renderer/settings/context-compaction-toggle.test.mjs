import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from '../test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'Event'],
  actEnvironment: false,
});
globalThis.React = React;
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: dom.window.navigator });
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.mixdogDesktop = { setTitleBarDimmed() {}, rendererDiagnostic() {} };

const { CategoryPanel } = await import('./capability-panels.tsx');

const LABEL = 'Compaction summary model';

async function renderContext(compaction, run, extraData = {}) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => {
    root.render(
      React.createElement(CategoryPanel, {
        category: 'context',
        context: {
          api: {},
          data: { compaction, autoClear: {}, sessionTitles: {}, ...extraData },
          snapshot: null,
          pending: '',
          run,
          save: run,
        },
      })
    );
  });
  return {
    select: () => document.querySelector(`button[role="combobox"][aria-label="${LABEL}"]`),
    async cleanup() {
      await act(async () => root.unmount());
      host.remove();
    },
  };
}

const warmSwitch = () =>
  document.querySelector('input[type="checkbox"][aria-label="Keep the Anthropic prompt cache warm"]');

test('cache warming: one switch, off by default, with the learning note; saves on/off', async () => {
  const calls = [];
  const run = async (capability, args) => {
    calls.push([capability, args]);
    return {};
  };
  let view = await renderContext({}, run);
  try {
    assert.ok(warmSwitch());
    assert.equal(warmSwitch().checked, false, 'absent setting: off');
    assert.match(document.body.textContent, /Learns each chat’s pace and warms only when it pays off\./);
    assert.equal(document.querySelectorAll('input[type="checkbox"][aria-label$="(idle)"]').length, 0, 'no target list');
    await act(async () => warmSwitch().click());
    assert.deepEqual(calls, [['setCacheWarmingEnabled', [true]]]);
  } finally {
    await view.cleanup();
  }
  view = await renderContext({}, run, { cacheWarming: { enabled: true } });
  try {
    assert.equal(warmSwitch().checked, true, 'saved on');
  } finally {
    await view.cleanup();
  }
});
