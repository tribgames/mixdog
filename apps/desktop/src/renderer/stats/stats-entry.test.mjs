import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { ActivityRailNavigation } from '../activity-rail-navigation.tsx';
import { openSharedStats } from '../shared-stats-window.ts';
import { sharedStatsHost } from '../test-support/shared-stats-fixture.mjs';
import { installTestDom } from '../test-support/test-dom.mjs';
import { waitFor } from '../test-support/wait-for.mjs';
import { SharedStatsHost } from './SharedStatsHost.tsx';

const entries = [{ id: 'sessions', label: 'sessions', icon: () => React.createElement('span') }];

async function app(t, host) {
  const { root, document, window } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Element', 'navigator'],
    rootId: 'root',
  });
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
const answering = (reply) => ({ asked: [], readCapabilities: async () => [reply] });

test('without a server for them the statistics have no entry', async (t) => {
  const { entry } = await app(t, answering({ ok: true, value: { sharing: { offered: false, joined: false } } }));
  assert.equal(entry(), null);
});

test('a core that does not know the statistics has no entry either', async (t) => {
  const { entry } = await app(t, answering({ ok: false, error: 'unknown' }));
  assert.equal(entry(), null);
});

test('the entry and the opening function open the same window', async (t) => {
  const { document, window, entry } = await app(t, sharedStatsHost());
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
  assert.equal(window.localStorage.getItem('mixdog.desktop.stats-offered'), '1');
});
