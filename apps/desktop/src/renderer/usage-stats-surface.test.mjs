import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act } from 'react';
import {
  CommandSurface,
  assertLoadFailure,
  harness,
  holdStatsDataCache,
  periodShown,
  pickPeriod,
  refreshStatsDataCache,
  restore,
  snapshot,
  t,
} from './usage-stats-surface-fixtures.mjs';

after(restore);

test('statistics open before the response and repaint cached figures immediately on reopen', async (context) => {
  const render = harness(context, CommandSurface);
  let resolve;
  const props = {
    surface: 'stats',
    open: true,
    onClose() {},
    api: {
      invokeCapability: () =>
        new Promise((yes) => {
          resolve = yes;
        }),
    },
  };
  await render(props);
  assert.equal(document.querySelector('[role="dialog"]').getAttribute('aria-busy'), 'true');
  const anchors = ['.stats-controls', '.stats-cards', '.stats-mix', '.stats-trend', '.usage-table-shell'];
  const initial = anchors.map((selector) => document.querySelector(selector));
  assert.equal(initial.every(Boolean), true);
  assert.equal(document.querySelector('.stats-surface').dataset.loading, 'true');
  assert.deepEqual(
    [...document.querySelectorAll('.stats-card > b')].map((node) => node.textContent),
    ['', '', '', '']
  );
  assert.equal(
    [...document.querySelectorAll('.stats-controls button')].every((node) => node.disabled),
    true
  );
  assert.equal(document.querySelector('.stats-surface').textContent.includes(t('No usage recorded yet.')), false);
  await act(async () => resolve({ value: snapshot() }));
  for (const [index, selector] of anchors.entries()) assert.equal(document.querySelector(selector), initial[index]);
  assert.equal(document.querySelector('.stats-surface').dataset.loading, undefined);
  assert.equal(document.querySelector('[role="dialog"]').getAttribute('aria-busy'), 'false');
  assert.equal(document.querySelectorAll('.stats-card').length, 4);
  assert.equal(document.querySelectorAll('.stats-card > b')[2].textContent, '1.2K');
  await render({ ...props, open: false });
  await render(props);
  assert.equal(document.querySelector('[role="dialog"]').getAttribute('aria-busy'), 'true');
  assert.equal(document.querySelectorAll('.stats-card > b')[2].textContent, '1.2K');
  assert.equal(document.querySelector('.stats-refresh-status').textContent, t('Refreshing…'));
  assert.ok(document.querySelector('.command-surface-header-actions .stats-refresh-status'));
  assert.equal(document.querySelector('.mixdog-settings__body .stats-refresh-status'), null);
  await act(async () => resolve({ value: snapshot('hour', 2400) }));
  assert.equal(document.querySelectorAll('.stats-card > b')[2].textContent, '2.4K');
});

test('closing statistics keeps a shared read without allowing it to reopen the dialog', async (context) => {
  const render = harness(context, CommandSurface);
  const resolvers = [];
  let closeCalls = 0;
  const props = {
    surface: 'stats',
    open: true,
    onClose() {
      closeCalls++;
    },
    api: {
      invokeCapability: () =>
        new Promise((yes) => {
          resolvers.push(yes);
        }),
    },
  };
  await render(props);
  document.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  assert.equal(closeCalls, 1);
  await render({ ...props, open: false });
  assert.equal(document.querySelector('[role="dialog"]'), null);
  await render(props);
  assert.equal(resolvers.length, 1, 'reopening joins the same authoritative read');
  assert.equal(document.querySelector('[role="dialog"]').getAttribute('aria-busy'), 'true');
  assert.equal(document.querySelector('.stats-surface').dataset.loading, 'true');
  assert.deepEqual(
    [...document.querySelectorAll('.stats-card > b')].map((node) => node.textContent),
    ['', '', '', '']
  );
  await act(async () => resolvers[0]({ value: snapshot('hour', 1200) }));
  assert.equal(document.querySelectorAll('.stats-card > b')[2].textContent, '1.2K');
  await render({ ...props, open: false });
  const background = refreshStatsDataCache(props.api);
  await new Promise(setImmediate); // the read reaches the host after the section lane's async check
  await act(async () => {
    resolvers[1]({ value: snapshot('hour', 2400) });
    await background;
  });
  assert.equal(document.querySelector('[role="dialog"]'), null, 'a completed background read stays hidden');
});

test('statistics show warmed figures in the first committed frame, including after closed usage growth', async (context) => {
  const commits = [];
  function Probe(props) {
    React.useLayoutEffect(() => {
      if (props.open) commits.push(document.querySelectorAll('.stats-card > b')[2]?.textContent);
    });
    return React.createElement(CommandSurface, props);
  }
  const render = harness(context, Probe);
  let update;
  let tokens = 1200;
  const api = {
    async invokeCapability() {
      return { value: snapshot('hour', tokens) };
    },
    subscribeState(listener) {
      update = listener;
      return () => {};
    },
  };
  const release = holdStatsDataCache(api);
  context.after(release);
  await refreshStatsDataCache(api);
  const props = { surface: 'stats', open: true, onClose() {}, api };
  await render(props);
  assert.equal(commits[0], '1.2K');
  await render({ ...props, open: false });
  tokens = 2400;
  update({ sessionId: 'one', stats: { inputTokens: 2200, outputTokens: 200, turns: 2 } });
  await refreshStatsDataCache(api);
  assert.equal(document.querySelector('[role="dialog"]'), null);
  commits.length = 0;
  await render(props);
  assert.equal(commits[0], '2.4K', 'the old 1.2K value is never committed on entry');
  assert.equal(document.querySelector('.stats-surface').dataset.loading, undefined);
  assert.ok(document.querySelector('.stats-provider-row').textContent.includes('2.4K'));
  assert.ok(document.querySelector('.stats-trend').textContent.includes('2.4K'));
});

test('entry during usage warmup paints the last figures at once and swaps in the one complete result', async (context) => {
  const render = harness(context, CommandSurface);
  let update;
  const resolvers = [];
  const api = {
    invokeCapability: () => new Promise((resolve) => resolvers.push(resolve)),
    subscribeState(listener) {
      update = listener;
      return () => {};
    },
  };
  const release = holdStatsDataCache(api);
  context.after(release);
  const initial = refreshStatsDataCache(api);
  await new Promise(setImmediate); // the read reaches the host after the section lane's async check
  resolvers[0]({ value: snapshot() });
  await initial;
  const props = { surface: 'stats', open: false, onClose() {}, api };
  await render(props);
  update({ sessionId: 'one', stats: { inputTokens: 2200, outputTokens: 200, turns: 2 } });
  await render({ ...props, open: true });
  assert.equal(resolvers.length, 2, 'entry shares the background read');
  assert.equal(document.querySelector('.stats-surface').dataset.loading, undefined);
  assert.equal(document.querySelectorAll('.stats-card > b')[2].textContent, '1.2K', 'no placeholder on entry');
  assert.ok(document.querySelector('.stats-provider-row').textContent.includes('1.2K'));
  await act(async () => resolvers[1]({ value: snapshot('hour', 2400) }));
  assert.equal(document.querySelectorAll('.stats-card > b')[2].textContent, '2.4K');
  assert.ok(document.querySelector('.stats-provider-row').textContent.includes('2.4K'));
});

test('switching statistics hosts during a read cannot display the previous host response', async (context) => {
  const render = harness(context, CommandSurface);
  const resolvers = [];
  const createApi = () => ({
    invokeCapability: () => new Promise((resolve) => resolvers.push(resolve)),
  });
  const props = { surface: 'stats', open: true, onClose() {} };
  await render({ ...props, api: createApi() });
  await render({ ...props, api: createApi() });
  assert.equal(resolvers.length, 2);
  await act(async () => resolvers[0]({ value: snapshot('hour', 9999) }));
  assert.equal(document.querySelector('.stats-surface').dataset.loading, 'true');
  assert.equal(document.querySelectorAll('.stats-card > b')[2].textContent, '');
  await act(async () => resolvers[1]({ value: snapshot('hour', 2400) }));
  assert.equal(document.querySelectorAll('.stats-card > b')[2].textContent, '2.4K');
});

test('an initial statistics failure presents the error without inventing an empty usage dashboard', async (context) => {
  const render = harness(context, CommandSurface);
  await render({
    surface: 'stats',
    open: true,
    onClose() {},
    api: {
      async invokeCapability() {
        throw new Error('usage offline');
      },
    },
  });
  await assertLoadFailure('usage offline');
  assert.equal(document.querySelector('.stats-surface'), null);
});

test('a reopen refresh failure retains the cached figures beside the error', async (context) => {
  const render = harness(context, CommandSurface);
  let fail = false;
  const props = {
    surface: 'stats',
    open: true,
    onClose() {},
    api: {
      async invokeCapability() {
        if (fail) throw new Error('refresh offline');
        return { value: snapshot() };
      },
    },
  };
  await render(props);
  await render({ ...props, open: false });
  fail = true;
  await render(props);
  await assertLoadFailure('refresh offline');
  assert.equal(document.querySelectorAll('.stats-card > b')[2].textContent, '1.2K');
});

test('a failed refresh behind stale figures shows the error and keeps the stale figures', async (context) => {
  const render = harness(context, CommandSurface);
  let fail = false;
  let update;
  const api = {
    async invokeCapability() {
      if (fail) throw new Error('refresh offline');
      return { value: snapshot() };
    },
    subscribeState(listener) {
      update = listener;
      return () => {};
    },
  };
  const release = holdStatsDataCache(api);
  context.after(release);
  await refreshStatsDataCache(api);
  // A turn lands while the dialog is closed: the warm figures are now stale.
  update({ sessionId: 'one', stats: { inputTokens: 100 } });
  fail = true;
  await render({ surface: 'stats', open: true, onClose() {}, api });
  await assertLoadFailure('refresh offline');
  assert.equal(document.querySelectorAll('.stats-card > b')[2].textContent, '1.2K', 'stale figures stay visible');
  assert.equal(
    document.querySelector('.stats-refresh-status'),
    null,
    'the finished refresh no longer reads as in progress'
  );
});

test('range failures retain the displayed period and values; yearly uses the new response', async (context) => {
  const render = harness(context);
  let resolve;
  let reject;
  const request = () =>
    new Promise((yes, no) => {
      resolve = yes;
      reject = no;
    });
  const data = { getUsageStats: snapshot() };
  await render({ data, request });
  const previousCards = document.querySelector('.stats-cards').textContent;
  await pickPeriod('Last 30 days');
  assert.equal(document.querySelector('.stats-cards').textContent, previousCards);
  assert.equal(periodShown(), t('Last 24 hours'));
  await act(async () => reject(new Error('offline')));
  assert.equal(periodShown(), t('Last 24 hours'));
  await assertLoadFailure('offline');
  await pickPeriod('Last 30 days');
  await act(async () => resolve(snapshot('day', 700)));
  assert.equal(periodShown(), t('Last 30 days'));
  await pickPeriod('All');
  await act(async () => resolve(snapshot('year', 900)));
  assert.equal(periodShown(), t('All'));
  assert.match(document.querySelectorAll('.stats-card > b')[2].textContent, /900/);
});

test('only a confirmed empty response uses the compact empty state', async (context) => {
  const render = harness(context);
  await render({ data: {}, request: async () => ({}), loading: true });
  assert.equal(document.querySelector('.stats-surface').dataset.empty, undefined);
  const empty = snapshot();
  empty.providers = [];
  empty.totals = { turns: 0, input: 0, output: 0, tokens: 0, costUsd: 0 };
  empty.hourly = [];
  empty.daily = [];
  await render({ data: { getUsageStats: empty }, request: async () => ({}), loading: false });
  assert.equal(document.querySelector('.stats-surface').dataset.empty, 'true');
  assert.equal(document.querySelector('.usage-empty').textContent, t('No usage recorded yet.'));
  assert.equal(document.querySelectorAll('.stats-card > b')[2].textContent, '0');
  await render({ data: { getUsageStats: snapshot() }, request: async () => ({}), loading: false });
  assert.equal(document.querySelector('.stats-surface').dataset.empty, undefined);
});
