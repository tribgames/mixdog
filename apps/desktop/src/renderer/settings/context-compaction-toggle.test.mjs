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

test('compaction summary select renders the saved mode, Smart by default, and saves summaryMode', async () => {
  const calls = [];
  const view = await renderContext({}, async (capability, args) => {
    calls.push([capability, args]);
    return {};
  });
  try {
    const select = view.select();
    assert.ok(select);
    assert.equal(select.querySelector('.mx-select-value').textContent, 'Smart');
    assert.equal(document.querySelector('input[aria-label="Use the Maintainer model for compaction"]'), null);
    await act(async () => select.click());
    const options = [...document.querySelectorAll('[role="option"]')];
    assert.deepEqual(
      options.map((option) => option.textContent),
      ['Smart', 'Maintainer', 'Conversation model']
    );
    await act(async () => options[2].click());
    assert.deepEqual(calls, [['setCompactionSettings', [{ summaryMode: 'self' }]]]);
  } finally {
    await view.cleanup();
  }
});

test('auto-clear idle windows name a custom provider by its registered name, built-ins by their label', async () => {
  const custom = 'custom-c07a1b4c-4df1-4f8a-9c10-2e5b8d9f0117';
  const view = await renderContext({}, async () => ({}), {
    autoClear: {
      providerDefaults: [{ provider: 'openai-oauth' }, { provider: custom }, { provider: 'custom-noname' }],
    },
    providerSetup: {
      api: [{ id: custom, name: 'Team Gateway', custom: true }],
      oauth: [{ id: 'openai-oauth', name: 'Renamed OAuth' }],
      local: [],
    },
  });
  try {
    const text = document.body.textContent;
    assert.match(text, /Team Gateway/);
    assert.equal(text.includes(custom), false);
    assert.match(text, /OpenAI OAuth/);
    assert.equal(text.includes('Renamed OAuth'), false);
    assert.match(text, /custom-noname/);
    assert.equal(text.includes('idle window'), false);
    assert.deepEqual(
      [...document.querySelectorAll('.settings-group > header h3')].map((h) => h.textContent),
      ['Session names', 'Compaction', 'Anthropic cache warming', 'Idle session cleanup']
    );
  } finally {
    await view.cleanup();
  }
});

const switchLabels = () =>
  [...document.querySelectorAll('input[type="checkbox"]')].map((input) => input.getAttribute('aria-label'));
const backgroundSwitch = () => document.querySelector('input[type="checkbox"][aria-label="Background compaction"]');

test('background compaction: below Auto-compact, on by default, on clears the key, off saves false', async () => {
  const calls = [];
  const run = async (capability, args) => {
    calls.push([capability, args]);
    return {};
  };
  let view = await renderContext({}, run);
  try {
    const labels = switchLabels();
    assert.equal(labels.indexOf('Background compaction'), labels.indexOf('Auto-compact') + 1);
    assert.match(
      document.body.textContent,
      /Writes a summary ahead as the context nears its limit and uses it when compacting\./
    );
    assert.equal(backgroundSwitch().checked, true, 'absent key: on');
    assert.equal(backgroundSwitch().disabled, false);
    await act(async () => backgroundSwitch().click());
    assert.deepEqual(calls, [['setCompactionSettings', [{ precompute: false }]]]);
  } finally {
    await view.cleanup();
  }
  calls.length = 0;
  view = await renderContext({ precompute: false }, run);
  try {
    assert.equal(backgroundSwitch().checked, false, 'saved off');
    await act(async () => backgroundSwitch().click());
    assert.deepEqual(calls, [['setCompactionSettings', [{ precompute: null }]]]);
  } finally {
    await view.cleanup();
  }
  view = await renderContext({ auto: false }, run);
  try {
    assert.equal(backgroundSwitch().disabled, true, 'auto-compact off disables it');
    assert.equal(backgroundSwitch().checked, true, 'keeps its value');
  } finally {
    await view.cleanup();
  }
});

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

test('compaction summary select shows each saved mode', async () => {
  for (const [summaryMode, label] of [
    ['smart', 'Smart'],
    ['maintainer', 'Maintainer'],
    ['self', 'Conversation model'],
  ]) {
    const view = await renderContext({ summaryMode }, async () => ({}));
    try {
      assert.equal(view.select().querySelector('.mx-select-value').textContent, label);
    } finally {
      await view.cleanup();
    }
  }
});
