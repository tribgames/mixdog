import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { ActivityRailNavigation } from '../activity-rail-navigation.tsx';
import { _forgetStatsForTest } from '../shared-stats.ts';
import { openSharedStats } from '../shared-stats-window.ts';
import { sharedStatsHost } from '../test-support/shared-stats-fixture.mjs';
import { installTestDom } from '../test-support/test-dom.mjs';
import { waitFor } from '../test-support/wait-for.mjs';
import { SharedStatsHost } from './SharedStatsHost.tsx';

const entries = [{ id: 'sessions', label: 'sessions', icon: () => React.createElement('span') }];

async function app(t, host, stored = {}) {
  _forgetStatsForTest();
  const { root, document, window } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Element', 'navigator'],
    rootId: 'root',
  });
  for (const [key, value] of Object.entries(stored)) window.localStorage.setItem(key, value);
  window.mixdogDesktop = Object.assign(host, {
    readActivityRailPins: async () => null,
    subscribeActivityRailPins: () => () => {},
  });
  await act(async () =>
    root.render(
      React.createElement(
        React.Fragment,
        null,
        React.createElement(ActivityRailNavigation, { entries, activeIds: [], onSelect: () => {} }),
        React.createElement(SharedStatsHost)
      )
    )
  );
  return { document, window, entry: () => document.querySelector('[data-open-stats]') };
}
const answering = (reply) => ({ readCapabilities: async () => [reply] });

const saying = (offered) => ({ ok: true, value: { sharing: { offered, joined: false } } });

for (const [what, reply] of [
  ['without a server for them', saying(false)],
  ['while the core does not know whether there is one', { ok: true, value: {} }],
  ['of a core that does not know the statistics', { ok: false, error: 'unknown' }],
]) {
  test(`${what} the statistics have no entry, nor had they one for a moment`, async (t) => {
    let answer;
    const answered = new Promise((resolve) => {
      answer = resolve;
    });
    const { entry } = await app(t, { readCapabilities: () => answered }, { 'mixdog.desktop.stats-offered': '1' });
    assert.equal(entry(), null);
    await act(async () => answer([reply]));
    assert.equal(entry(), null);
  });
}

test('the entry goes when the core no longer knows of a server, and comes back with one', async (t) => {
  const listeners = new Set();
  const sections = {
    core: async () => false,
    snapshot: async () => ({ status: 'ready', entries: [] }),
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
  const host = { ...answering(saying(true)), sections };
  const { entry } = await app(t, host);
  await waitFor(() => entry());
  const reconnected = async (reply) => {
    host.readCapabilities = async () => [reply];
    await act(async () => {
      for (const listener of listeners) listener({ kind: 'status', status: 'ready' });
    });
    return Boolean(entry());
  };
  assert.equal(await reconnected({ ok: false, error: 'unknown' }), false);
  assert.equal(await reconnected(saying(true)), true);
  assert.equal(await reconnected(saying(false)), false);
});

test('the entry and the opening function open the same window', async (t) => {
  const { document, entry } = await app(t, sharedStatsHost());
  await waitFor(() => entry());
  const shown = () => document.querySelector('[role="dialog"] .mx-dialog-name h2');
  assert.equal(shown(), null);
  await act(async () => entry().click());
  await waitFor(() => shown());
  await act(async () => document.querySelector('.mx-dialog-close').click());
  assert.equal(shown(), null);
  await act(async () => openSharedStats());
  await waitFor(() => shown());
  assert.equal(shown().textContent, 'Dashboard');
});
