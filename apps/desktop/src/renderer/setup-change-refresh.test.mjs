import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { resetMixyStatus, useMixyStatus } from './mixy-identity.ts';
import { useSettingsChangeSync } from './setup-change-refresh.ts';
import { resetSidebarReferenceCache, useSidebarReferences } from './sidebar-reference-cache.ts';

/** A client with the bots and the routines on screen; the other client's changes are written to `host`. */
async function mountClient(t) {
  resetMixyStatus();
  resetSidebarReferenceCache();
  const { dom, root } = installTestDom(t, {
    expose: ['navigator', 'HTMLElement', 'Event', 'CustomEvent'],
    rootId: 'root',
  });
  const host = { created: false, schedules: [] };
  /** Reads each capability started, and those waiting while `host.hold` holds them. */
  const reads = {};
  const held = [];
  let settingsChanged = null;
  let push = null;
  const api = {
    invokeCapability: async ({ capability }) => {
      reads[capability] = (reads[capability] ?? 0) + 1;
      let value = null;
      if (capability === 'getLeadStatus') value = { created: host.created, name: '', avatar: null };
      if (capability === 'getChannelSetup') value = { schedules: [...host.schedules] };
      if (host.hold) await new Promise((resolve) => held.push(resolve));
      return { value };
    },
    subscribeSettingsChanged: (listener) => {
      settingsChanged = listener;
      return () => {};
    },
    sections: {
      core: async () => false,
      snapshot: async () => ({ status: 'ready', entries: [] }),
      subscribe: (listener) => {
        push = listener;
        return () => {};
      },
    },
  };
  const keys = ['channelSetup'];
  const shown = () => dom.window.document.getElementById('root').textContent;
  function Client() {
    useSettingsChangeSync(api);
    const { created } = useMixyStatus(api);
    const { values } = useSidebarReferences(api, keys);
    return `${created} ${(values.channelSetup.schedules || []).join(',')}`;
  }
  await act(async () => root.render(React.createElement(Client)));
  await act(async () => new Promise((resolve) => setImmediate(resolve)));
  assert.equal(shown(), 'false ');
  const during = async (run) => {
    await act(async () => {
      run();
      await new Promise((resolve) => setImmediate(resolve));
    });
  };
  t.after(() => {
    resetMixyStatus();
    resetSidebarReferenceCache();
  });
  return {
    host,
    reads,
    release: () =>
      during(() => {
        host.hold = false;
        for (const resume of held.splice(0)) resume();
      }),
    shown,
    tell: (scope) => during(() => settingsChanged({ scope })),
    status: (status) => during(() => push({ kind: 'status', status })),
    event: (name) => during(() => dom.window.dispatchEvent(new dom.window.Event(name))),
  };
}

test('a bot and a schedule another client made, changed or deleted show as soon as the core says so', async (t) => {
  const { host, shown, tell } = await mountClient(t);
  Object.assign(host, { created: true, schedules: ['daily'] });
  await tell('agent');
  assert.equal(shown(), 'true daily');
  host.schedules = ['weekly'];
  await tell('agent');
  assert.equal(shown(), 'true weekly');
  Object.assign(host, { created: false, schedules: [] });
  await tell('agent');
  assert.equal(shown(), 'false ');
});

test('a desktop window whose core connection came back reads what it missed', async (t) => {
  const { host, shown, status } = await mountClient(t);
  await status('reconnecting');
  Object.assign(host, { created: true, schedules: ['daily'] });
  await status('ready');
  assert.equal(shown(), 'true daily');
});

for (const name of ['mixdog:remote-reconnected', 'mixdog:remote-state-gap'])
  test(`a phone reads what it missed on ${name}`, async (t) => {
    const { host, shown, event } = await mountClient(t);
    Object.assign(host, { created: true, schedules: ['daily'] });
    await event(name);
    assert.equal(shown(), 'true daily');
  });
