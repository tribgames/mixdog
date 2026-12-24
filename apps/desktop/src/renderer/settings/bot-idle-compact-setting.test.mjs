// Settings → Bots → Compact ahead while resting: the Bots page over the real settings api and a fake core that keeps one
// config document, so the switch is a `config/value/write` of `desktop.botIdlePrecompute`.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { installTestDom } from '../test-support/test-dom.mjs';
import { createSettingsApi } from '../core-direct/api-settings.ts';
import { BotsPanel } from './desktop-pet-toggle.tsx';

const settle = () => act(async () => new Promise((done) => setTimeout(done, 0)));

function fakeCore(config, { fails = false } = {}) {
  const writes = [];
  const call = async (method, params) => {
    if (method === 'config/value/write') {
      writes.push(params);
      if (fails) throw new Error('refused');
      config.desktop = { ...config.desktop, botIdlePrecompute: params.value };
      return { values: [params.value] };
    }
    if (method === 'config/read') return { config };
    return undefined;
  };
  const connection = {
    call,
    notify() {},
    attach: () => () => undefined,
    watchFiles: async () => undefined,
    unwatchFiles: async () => undefined,
    whenAppSnapshot: async () => ({
      status: 'ready',
      entries: Object.entries(config).map(([key, value]) => ({ section: 'config', key, revision: 1, value })),
    }),
    whenSynced: async () => undefined,
    onEvent: () => () => undefined,
    onStoreChange: () => () => undefined,
    client: () => ({ store: {} }),
  };
  const api = createSettingsApi({ connection, window: () => undefined, pcClient: () => null, call, setSender() {} });
  return { api, writes, config };
}

async function mount(t, api) {
  const dom = installTestDom(t, {
    rootId: 'root',
    expose: ['HTMLElement', 'Element', 'Node', 'MouseEvent', 'PointerEvent', 'Event', 'CustomEvent', 'KeyboardEvent'],
  });
  dom.window.mixdogDesktop = api;
  await act(async () =>
    dom.root.render(React.createElement(BotsPanel, { data: {}, pending: '', run: async () => {} }))
  );
  await settle();
  return dom.window.document;
}

const toggle = (document) => document.querySelector('input[aria-label="Compact ahead while resting"]');

for (const [name, config, shown] of [
  ['is on by default', {}, true],
  ['shows a value set by hand', { agent: { compaction: { idlePrecompute: false } } }, false],
  [
    'shows its own value over one set by hand',
    { agent: { compaction: { idlePrecompute: false } }, desktop: { botIdlePrecompute: true } },
    true,
  ],
]) {
  test(`the switch ${name}`, async (t) => {
    const document = await mount(t, fakeCore(config).api);
    assert.equal(toggle(document).checked, shown);
  });
}

test('switching stores desktop.botIdlePrecompute and leaves the setting of every conversation alone', async (t) => {
  const { api, writes, config } = fakeCore({ agent: { compaction: { auto: true } } });
  const document = await mount(t, api);
  for (const value of [false, true]) {
    await act(async () => toggle(document).click());
    await settle();
    assert.deepEqual(writes.at(-1), { path: 'desktop.botIdlePrecompute', value, announce: 'desktop' });
    assert.equal(toggle(document).checked, value);
  }
  assert.deepEqual(config.agent, { compaction: { auto: true } });
});

test('a switch that could not be saved returns to the stored value and says so', async (t) => {
  const document = await mount(t, fakeCore({}, { fails: true }).api);
  await act(async () => toggle(document).click());
  await settle();
  assert.equal(toggle(document).checked, true);
  assert.ok(document.querySelector('[role="alert"]'));
});
