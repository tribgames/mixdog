import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

function updaterApi() {
  const calls = [];
  const api = {
    calls,
    async readCapabilities(requests) {
      return requests.map(() => ({ ok: true, value: null }));
    },
    async invokeCapability() {
      return { value: null, snapshot: null };
    },
    async listProviderModels() {
      return [];
    },
    async getSnapshot() {
      return null;
    },
    async getUpdaterState() {
      return { status: 'idle' };
    },
    async checkForDesktopUpdate() {
      calls.push(['check']);
      return { status: 'ready', version: '9.1.0' };
    },
    async showDesktopUpdate(confirmed) {
      calls.push(['install', confirmed]);
      return { status: 'installing', version: '9.1.0' };
    },
    subscribeState: () => () => {},
    subscribeUpdaterState: () => () => {},
  };
  return api;
}

const button = (document, text) =>
  [...document.querySelectorAll('button')].find((node) => node.textContent.trim() === text);

test('checking for an update shows the found version, and installing it shows the install', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  const { CapabilitySettings, preloadCapabilitySettings } = await import('./CapabilitySettings');
  const api = updaterApi();
  await preloadCapabilitySettings(api);
  await act(async () =>
    root.render(React.createElement(CapabilitySettings, { api, active: true, category: 'system' }))
  );
  await act(async () => button(document, 'Check now').click());
  assert.deepEqual(api.calls, [['check']]);
  assert.ok(button(document, 'Update to v9.1.0'), 'the checked state is shown');
  await act(async () => button(document, 'Update to v9.1.0').click());
  assert.deepEqual(api.calls, [['check'], ['install', false]]);
  assert.match(document.body.textContent, /Installing v9\.1\.0/);
  await act(async () => root.render(null));
});

test('a failed update check leaves the panel usable again', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  const { CapabilitySettings, preloadCapabilitySettings } = await import('./CapabilitySettings');
  const api = updaterApi();
  api.checkForDesktopUpdate = async () => {
    api.calls.push(['check']);
    throw new Error('offline');
  };
  await preloadCapabilitySettings(api);
  await act(async () =>
    root.render(React.createElement(CapabilitySettings, { api, active: true, category: 'system' }))
  );
  await act(async () => button(document, 'Check now').click());
  await act(async () => button(document, 'Check now').click());
  assert.deepEqual(api.calls, [['check'], ['check']], 'the pending key is cleared after the failure');
  await act(async () => root.render(null));
});
