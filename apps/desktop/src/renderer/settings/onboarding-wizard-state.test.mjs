import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { installTestDom } from '../test-support/test-dom.mjs';

const DOM = { rootId: 'root', expose: ['HTMLElement', 'Node', 'Event'] };
const { useOnboardingSetup } = await import('./onboarding-wizard-state.ts');

async function mountSetup(t, readCapabilities) {
  const dom = installTestDom(t, DOM);
  const errors = [];
  const setError = (message) => errors.push(message);
  const api = { readCapabilities };
  const seen = { hook: null };
  function Probe() {
    seen.hook = useOnboardingSetup(api, setError);
    return null;
  }
  await act(async () => dom.root.render(React.createElement(Probe)));
  return { seen, errors, dom };
}

// Installs the window's store for the rest of this file: keep it last.
test('on a core connection a pending setup takes the pushed authoritative setup at once, without reading again', async (t) => {
  const { installSectionStore } = await import('../section-store-model.ts');
  const pending = { pendingSecrets: true, api: [{ id: 'gemini', authenticated: true }] };
  let push;
  installSectionStore({
    snapshot: async () => ({
      status: 'connected',
      entries: [{ section: 'providerSetup', key: null, revision: 1, value: pending }],
    }),
    subscribe: (listener) => {
      push = listener;
      return () => undefined;
    },
  });
  let reads = 0;
  const { seen } = await mountSetup(t, async (requests) => {
    reads += 1;
    return requests.map(() => ({ ok: true, value: { title: 'Dev' } }));
  });
  await act(async () => new Promise((resolve) => setImmediate(resolve)));
  assert.equal(seen.hook.providerSetup, pending);
  const entry = (revision, value) => ({
    section: 'providerSetup',
    key: null,
    entry: { section: 'providerSetup', key: null, revision, value },
  });
  await act(async () => push({ kind: 'sections', changes: [entry(2, { ...pending })] }));
  assert.equal(seen.hook.providerSetup.pendingSecrets, true);
  const real = { api: [{ id: 'gemini', authenticated: false }] };
  await act(async () => push({ kind: 'sections', changes: [entry(3, real)] }));
  assert.deepEqual(seen.hook.providerSetup, real);
  assert.equal(reads, 1, 'only the profile was read through the bridge');
});
