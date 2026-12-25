import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { resetMixyStatus, useMixyStatus } from './mixy-identity.ts';
import { subscribeSetupChanges, useSettingsChangeSync, useSetupChangeAnnouncer } from './setup-change-refresh.ts';
import { resetSidebarReferenceCache, useSidebarReferences } from './sidebar-reference-cache.ts';

async function mountAnnouncer(t) {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><html><body><div id="root"></div></body></html>',
    jsdom: { url: 'about:blank' },
    expose: ['navigator', 'HTMLElement', 'Event', 'CustomEvent'],
    actEnvironment: false,
  });
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const counter = { announced: 0 };
  const unsubscribe = subscribeSetupChanges(() => {
    counter.announced += 1;
  });
  let laneListener = null;
  const subscribeSessionLanes = (listener) => {
    laneListener = listener;
    return () => {};
  };
  let change = null;
  function Harness() {
    useSetupChangeAnnouncer(change, 's1', subscribeSessionLanes);
    return null;
  }
  const root = createRoot(dom.window.document.getElementById('root'));
  t.after(async () => {
    unsubscribe();
    await act(async () => root.unmount());
    restore();
  });
  return {
    counter,
    render: async (next) => {
      change = next;
      await act(async () => root.render(React.createElement(Harness)));
    },
    lane: (sessionId, setupChanged) => laneListener({ sessionId, snapshot: { setupChanged } }),
  };
}

test('each new App-snapshot setup change announces once', async (t) => {
  const { counter, render } = await mountAnnouncer(t);
  await render(null);
  assert.equal(counter.announced, 0);
  await render({ action: 'save_project', seq: 1, at: Date.now() });
  assert.equal(counter.announced, 1);
  await render({ action: 'save_project', seq: 1, at: Date.now() });
  assert.equal(counter.announced, 1, 'a re-render of the same change does not announce again');
  await render({ action: 'save_project', seq: 2, at: Date.now() });
  assert.equal(counter.announced, 2);
});

test('a change arriving on a session lane announces once, per session', async (t) => {
  const { counter, render, lane } = await mountAnnouncer(t);
  await render({ action: 'save_project', seq: 2, at: Date.now() });
  assert.equal(counter.announced, 1);
  lane('s1', { action: 'save_project', seq: 2, at: Date.now() });
  assert.equal(counter.announced, 1, 'the same change arriving on the lane is already announced');
  lane('s2', { action: 'set_route', seq: 1, at: Date.now() });
  assert.equal(counter.announced, 2);
});

test('a replayed change older than the TTL is history', async (t) => {
  const { counter, render, lane } = await mountAnnouncer(t);
  await render(null);
  lane('s3', { action: 'set_route', seq: 1, at: Date.now() - 60_000 });
  assert.equal(counter.announced, 0);
});

test("a runtime's settings-changed announcement is left to the host event, never once per lane", async (t) => {
  const { counter, render, lane } = await mountAnnouncer(t);
  await render(null);
  lane('s4', { action: 'settings_changed', seq: 1, at: Date.now() });
  await render({ action: 'settings_changed', seq: 3, at: Date.now() });
  assert.equal(counter.announced, 0);
});

test('a permissions scope is a valid settings-changed broadcast', async () => {
  const { readSettingsChange } = await import('../shared/settings-changed.ts');
  assert.deepEqual(readSettingsChange({ scope: 'permissions' }), { scope: 'permissions' });
  assert.deepEqual(readSettingsChange({ scope: 'agent' }), { scope: 'agent' });
  assert.equal(readSettingsChange({ scope: 'other' }), null);
});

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

for (const [what, announce] of [
  ['changes announced in a burst', async (client) => client.tell('agent')],
  [
    'the two events of one phone reconnect',
    async (client) => {
      await client.event('mixdog:remote-state-gap');
      await client.event('mixdog:remote-reconnected');
    },
  ],
])
  test(`${what} cost one read under way and one more, and the last state shows`, async (t) => {
    const client = await mountClient(t);
    const { host, reads, release, shown } = client;
    for (const capability of Object.keys(reads)) delete reads[capability];
    host.hold = true;
    for (const schedules of [['a'], ['a', 'b'], ['c']]) {
      Object.assign(host, { created: true, schedules });
      await announce(client);
    }
    const running = { getLeadStatus: reads.getLeadStatus, getChannelSetup: reads.getChannelSetup };
    assert.deepEqual(running, { getLeadStatus: 1, getChannelSetup: 1 });
    await release();
    assert.equal(shown(), 'true c');
    assert.deepEqual([reads.getLeadStatus, reads.getChannelSetup], [2, 2]);
  });
