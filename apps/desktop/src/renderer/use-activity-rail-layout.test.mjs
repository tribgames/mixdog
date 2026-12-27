// Several clients of one host: each is the hook over an api that answers as the core does (mixdog-core-config activity_rail.rs).
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import {
  activityRailPinsOf,
  normalizeActivityRailLayout,
  reconcileActivityRailLayout,
} from '../shared/activity-rail-layout.ts';
import { REMOTE_CONNECTION_READY_EVENT, remoteConnectionInterruptedError } from './remote-connection-state.ts';
import { adapter } from './remote-protocol-settings.ts';
import { installTestDom } from './test-support/test-dom.mjs';
import { useActivityRailLayout } from './use-activity-rail-layout.ts';

const DEFAULT = normalizeActivityRailLayout(null);
const without = (ids, id) => ids.filter((other) => other !== id);
const hide = (layout, id) => ({ ...layout, hidden: [...layout.hidden, id] });
const show = (layout, id) => ({ ...layout, hidden: without(layout.hidden, id) });
const raise = (layout, id) => ({
  ...layout,
  upper: [id, ...without(layout.upper, id)],
  lower: without(layout.lower, id),
});

function hostOf({ movesAll = true, state = null } = {}) {
  const host = { state, writes: [], listeners: new Set() };
  const store = (layout, pins) => {
    host.state = { pins, revision: (host.state?.revision ?? 0) + 1, ...(layout ? { layout } : {}) };
    for (const listener of host.listeners) listener(host.state);
    return host.state;
  };
  host.writePins = (pins) => {
    host.writes.push('pins');
    if (!movesAll) return store(host.state?.layout, pins);
    return store(
      reconcileActivityRailLayout(
        reconcileActivityRailLayout(host.state?.layout, host.state?.pins ?? activityRailPinsOf(DEFAULT)),
        pins
      ),
      pins
    );
  };
  /** `answer`: what a client's write answer goes through. */
  host.api = (answer = async (value) => value) => ({
    readActivityRailPins: async () => host.state,
    updateActivityRailPins: async (pins) => answer(host.writePins(pins)),
    subscribeActivityRailPins: (listener) => {
      host.listeners.add(listener);
      return () => host.listeners.delete(listener);
    },
    activityRailMovesAll: async () => movesAll,
    updateActivityRailLayout: async (layout, revision) => {
      if (revision !== (host.state?.revision ?? 0)) return { saved: false, state: host.state };
      host.writes.push('layout');
      return answer({ saved: true, state: store(layout, activityRailPinsOf(layout)) });
    },
  });
  return host;
}

async function clients(t, apis, seed = {}) {
  const { restore } = installTestDom(null, {
    html: '<!doctype html><div id="root"></div>',
    jsdom: { url: 'http://localhost/' },
  });
  for (const [key, value] of Object.entries(seed)) window.localStorage.setItem(key, value);
  const held = [];
  const first = [];
  const Client = ({ api, index }) => {
    held[index] = useActivityRailLayout(api);
    first[index] ??= held[index].layout;
    return null;
  };
  const root = createRoot(document.getElementById('root'));
  t.after(async () => {
    await act(async () => root.unmount());
    restore();
  });
  await act(async () => root.render(apis.map((api, index) => React.createElement(Client, { key: index, api, index }))));
  return { held, first };
}

test('changes two clients and an older one make at the same time all stand, and every client shows them', async (t) => {
  const host = hostOf();
  const { held } = await clients(t, [host.api(), host.api()]);
  await act(async () => held[0].saveLayout(hide(held[0].layout, 'usage')));
  assert.ok(held[1].layout.hidden.includes('usage'), 'a change of the layout alone reaches the other client');
  await act(async () => {
    held[0].saveLayout(raise(held[0].layout, 'statistics'));
    held[1].saveLayout(hide(held[1].layout, 'agents'));
    host.writePins(['search', ...without(host.state.pins, 'skills')]);
  });
  for (const { layout } of held) {
    assert.deepEqual(layout, held[0].layout);
    assert.equal(layout.upper.includes('statistics'), true);
    assert.deepEqual(
      ['usage', 'agents', 'skills', 'search'].map((id) => layout.hidden.includes(id)),
      [true, true, true, false]
    );
  }
  assert.deepEqual(host.state.pins, activityRailPinsOf(held[0].layout));
  await act(async () => held[1].resetLayout());
  for (const { layout } of held) assert.deepEqual(layout, DEFAULT);
});

test('a late answer and a change missed while disconnected both end on what the host holds', async (t) => {
  const host = hostOf();
  let release;
  const slow = async (value) => {
    await new Promise((resolve) => {
      release = resolve;
    });
    return value;
  };
  const { held } = await clients(t, [host.api(slow), host.api()]);
  await act(async () => held[0].saveLayout(hide(held[0].layout, 'usage')));
  await act(async () => held[1].saveLayout(show(held[1].layout, 'usage')));
  await act(async () => release());
  assert.equal(held[0].layout.hidden.includes('usage'), false, 'the older answer does not undo the newer change');

  host.listeners.clear();
  host.writePins(['studio']);
  await act(async () => window.dispatchEvent(new window.Event(REMOTE_CONNECTION_READY_EVENT)));
  assert.deepEqual(
    held.map(({ layout }) => activityRailPinsOf(layout)),
    [['studio'], ['studio']]
  );
});

test('a save the host refuses returns to the confirmed layout', async (t) => {
  const host = hostOf({ state: { pins: ['studio'], revision: 3 } });
  const api = { ...host.api(), updateActivityRailLayout: async () => Promise.reject(new Error('disk full')) };
  const { warn } = console;
  console.warn = () => {};
  t.after(() => {
    console.warn = warn;
  });
  const { held } = await clients(t, [api]);
  await act(async () => held[0].saveLayout(hide(held[0].layout, 'usage')));
  assert.deepEqual(held[0].layout, reconcileActivityRailLayout(null, ['studio']));
});

test('a refused save before the first read got through ends on what the host holds, not on the cached layout', async (t) => {
  const { warn } = console;
  console.warn = () => {};
  t.after(() => {
    console.warn = warn;
  });
  const states = [{ pins: ['studio'], revision: 3 }, null];
  const apis = states.map((state) => {
    let lapsed = false;
    return {
      ...hostOf({ state }).api(),
      readActivityRailPins: async () => {
        if (lapsed) return state;
        lapsed = true;
        throw remoteConnectionInterruptedError();
      },
      updateActivityRailLayout: async () => Promise.reject(new Error('disk full')),
    };
  });
  const cached = raise(DEFAULT, 'usage');
  const { held } = await clients(t, apis, { 'mixdog.desktop.activity-rail-layout.v1': JSON.stringify(cached) });
  for (const [index, state] of states.entries()) {
    assert.equal(held[index].layout.upper[0], 'usage');
    await act(async () => held[index].saveLayout(hide(held[index].layout, 'agents')));
    assert.deepEqual(held[index].layout, state ? reconcileActivityRailLayout(null, state.pins) : DEFAULT);
  }
});

test('a host that stores no layout takes the pins alone, whatever its config still holds of one', async (t) => {
  const left = raise(DEFAULT, 'usage');
  const host = hostOf({ movesAll: false, state: { pins: ['agents', 'search'], revision: 5, layout: left } });
  const { held, first } = await clients(t, [host.api()], {
    'mixdog.desktop.activity-rail-pins.v1': '["agents","search"]',
  });
  assert.deepEqual(activityRailPinsOf(first[0]), ['agents', 'search'], 'the pins kept by 1.5.9 paint the first start');
  assert.equal(held[0].movesAll, false);
  assert.equal(held[0].layout.upper[0], 'usage');
  await act(async () => held[0].saveLayout(hide(held[0].layout, 'agents')));
  assert.deepEqual([host.writes, host.state.pins], [['pins'], ['search']]);
  await act(async () => held[0].resetLayout());
  assert.deepEqual([host.writes, host.state.pins], [['pins', 'pins'], activityRailPinsOf(DEFAULT)]);
});

const refusal = (data) => Object.assign(new Error(data.reason), { detail: { kind: 'rpc', data } });

/** A paired phone over the settings adapter: the core refuses it `config/read`, and what the host holds reaches it only when it
 *  `arrives`, as the snapshot of its connection or as a pushed section. */
function phoneOf(t, host) {
  const sent = [];
  const listeners = new Set();
  let desktop;
  let feed;
  const now = () => ({
    activityRailPins: { pins: host.state.pins, revision: host.state.revision },
    ...(host.state.layout ? { activityRailLayout: { ...host.state.layout, revision: host.state.revision } } : {}),
  });
  const client = {
    server: { capabilities: { remote: { activityRailLayout: true } } },
    store: {
      appFeed: () => feed,
      section: (name, key) => (name === 'config' && key === 'desktop' && desktop ? { value: desktop } : undefined),
      subscribe: (listener) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    },
    on: () => () => {},
    call: async (method, { path, value }) => {
      sent.push(method);
      if (method !== 'config/value/write') throw refusal({ reason: 'permissionDenied', method, origin: 'relay' });
      assert.equal(path, 'desktop.activityRailLayout');
      const { revision, ...layout } = value;
      const { saved } = await host.api().updateActivityRailLayout(layout, revision);
      if (!saved) throw refusal({ reason: 'domainError', domain: 'config', code: 'ACTIVITY_RAIL_STALE' });
      return { values: [now().activityRailLayout], config: { desktop: now() } };
    },
  };
  const ctx = {
    activityRailPinsListeners: new Set(),
    fanOut: (set, value) => {
      for (const listener of set) listener(value);
    },
  };
  const link = {
    ctx,
    client: () => client,
    onClient: (listener) => {
      listener(client);
      return () => {};
    },
  };
  t.after(adapter.install(link));
  const call =
    (name) =>
    async (...args) =>
      adapter.calls[name](args, link);
  return {
    sent,
    arrives() {
      const change = feed ? { type: 'section', section: 'config', key: 'desktop' } : { type: 'appSnapshot' };
      feed = { epoch: 'core', seq: 1 };
      desktop = now();
      for (const listener of [...listeners]) listener(change);
    },
    api: {
      readActivityRailPins: call('readActivityRailPins'),
      updateActivityRailPins: call('updateActivityRailPins'),
      updateActivityRailLayout: call('updateActivityRailLayout'),
      activityRailMovesAll: call('activityRailMovesAll'),
      subscribeActivityRailPins: (listener) => {
        ctx.activityRailPinsListeners.add(listener);
        return () => ctx.activityRailPinsListeners.delete(listener);
      },
    },
  };
}

test('a phone that reads before its connection holds the config shows the stored rail and changes it', async (t) => {
  const stored = hide(raise(DEFAULT, 'statistics'), 'usage');
  const host = hostOf({ state: { pins: activityRailPinsOf(stored), revision: 7, layout: stored } });
  const phone = phoneOf(t, host);
  const { held } = await clients(t, [phone.api]);
  await act(async () => phone.arrives());
  assert.deepEqual(held[0].layout, normalizeActivityRailLayout(stored));
  await act(async () => held[0].saveLayout(hide(held[0].layout, 'agents')));
  assert.deepEqual(phone.sent, ['config/value/write']);
  assert.ok(host.state.layout.hidden.includes('agents'));
  await act(async () => phone.arrives());

  // The PC changes the rail, and the phone saves before that change has reached it.
  await act(async () => host.api().updateActivityRailLayout(show(host.state.layout, 'usage'), host.state.revision));
  await act(async () => held[0].saveLayout(hide(held[0].layout, 'projects')));
  await act(async () => phone.arrives());
  assert.deepEqual(new Set(phone.sent), new Set(['config/value/write']));
  assert.deepEqual(
    ['statistics', 'usage', 'agents', 'projects'].map((id) => host.state.layout.hidden.includes(id)),
    [false, false, true, true]
  );
  assert.equal(host.state.layout.upper[0], 'statistics');
  assert.deepEqual(held[0].layout, normalizeActivityRailLayout(host.state.layout));
});
