import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import { act } from 'react';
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
