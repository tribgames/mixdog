import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import { act } from 'react';
import {
  axisLabels,
  button,
  harness,
  periodShown,
  pickPeriod,
  restore,
  snapshot,
  t,
} from './usage-stats-surface-fixtures.mjs';

after(restore);

test('period arrows update cards and models, block future navigation, and need no return button', async (context) => {
  const render = harness(context);
  const calls = [];
  const request = async (_capability, args) => {
    const selection = args[0];
    calls.push(selection);
    const result = snapshot(selection.view, selection.anchor ? 600 : 1200, selection.anchor);
    result.providers[0].models = [{ ...result.providers[0], model: 'period-model' }];
    return result;
  };
  const named = (label) => document.querySelector(`button[aria-label="${t(label)}"]`);
  await render({ data: { getUsageStats: snapshot() }, request });
  await pickPeriod('Last 30 days');
  assert.equal(
    document.querySelector('.stats-period-label').textContent,
    new Intl.DateTimeFormat('en', { year: 'numeric', month: 'short', day: 'numeric' }).formatRange(
      new Date(2026, 7, 15),
      new Date(2026, 8, 13)
    )
  );
  assert.equal(named('Next period').disabled, true);
  assert.equal(button('Current period'), undefined);
  await act(async () => named('Previous period').click());
  assert.deepEqual(calls.at(-1), { view: 'day', anchor: '2026-08-14' });
  assert.equal(named('Next period').disabled, false);
  assert.equal(document.querySelectorAll('.stats-card > b')[2].textContent, '600');
  assert.equal(document.querySelector('tr[data-usage-provider]:not([data-heading])').cells[8].textContent, '600');
  assert.equal(button('Current period'), undefined);
  await act(async () => named('Next period').click());
  assert.deepEqual(calls.at(-1), { view: 'day', anchor: '2026-09-13' });
  assert.equal(named('Next period').disabled, true);
  await pickPeriod('Last 90 days');
  await act(async () => named('Previous period').click());
  assert.deepEqual(calls.at(-1), { view: 'week', anchor: '2026-06-15' });
  await act(async () => named('Next period').click());
  assert.deepEqual(calls.at(-1), { view: 'week', anchor: '2026-09-13' });
  assert.equal(named('Next period').disabled, true);
  await pickPeriod('Last year');
  await act(async () => named('Previous period').click());
  assert.deepEqual(calls.at(-1), { view: 'month', anchor: '2025-09-13' });
  await pickPeriod('All');
  assert.deepEqual(calls.at(-1), { view: 'year' });
  assert.equal(document.querySelector('.stats-period-arrow'), null);
  await pickPeriod('Last 24 hours');
  assert.deepEqual(calls.at(-1), { view: 'year' }, 'the last 24 hours is the live figure, not read again');
  assert.equal(document.querySelector('.stats-period-arrow'), null);
});

test('returning to the last 24 hours follows the live figures again', async (context) => {
  const render = harness(context);
  const request = async (_capability, [selection]) => snapshot(selection.view, 700);
  const tokensCard = () => document.querySelectorAll('.stats-card > b')[2].textContent;
  await render({ data: { getUsageStats: snapshot('hour', 400) }, request });
  await pickPeriod('Last 30 days');
  assert.equal(tokensCard(), '700');
  await pickPeriod('Last 24 hours');
  assert.equal(periodShown(), t('Last 24 hours'));
  assert.equal(tokensCard(), '400');
  // A usage change hands the surface new live figures.
  await render({ data: { getUsageStats: snapshot('hour', 500) }, request });
  assert.equal(tokensCard(), '500');
});

test('weekly partial buckets never label a date before the last 90 days or after today', async (context) => {
  const render = harness(context);
  const stats = snapshot('week');
  stats.daily = [
    { day: '2026-06-16', tokens: 10, turns: 1 },
    { day: '2026-06-17', tokens: 20, turns: 1 },
    { day: '2026-09-13', tokens: 30, turns: 1 },
  ];
  await render({ data: { getUsageStats: snapshot() }, request: async () => stats });
  await pickPeriod('Last 90 days');
  const bars = [...document.querySelectorAll('.stats-trend-bar')];
  assert.match(bars[0].getAttribute('aria-label'), /^2026-06-16.*30/);
  assert.deepEqual(axisLabels(), ['Jun 16', 'Sep 13']);
});

test('seven-day and custom controls submit explicit date bounds without pagination on a custom range', async (context) => {
  const render = harness(context);
  const calls = [];
  const request = async (_capability, [options]) => {
    calls.push(options);
    return snapshot(options.view, 1200, options.anchor, {
      startDay: options.startDay,
      endDay: options.endDay,
    });
  };
  await render({ data: { getUsageStats: snapshot() }, request });
  await pickPeriod('Last 7 days');
  assert.deepEqual(calls.at(-1), { view: '7d' });
  await pickPeriod('Custom');
  assert.equal(periodShown(), t('Custom'));
  assert.equal(calls.length, 1, 'opening the editor must not query an unapplied range');
  await pickPeriod('Last 7 days');
  assert.equal(document.querySelector('.stats-custom-range'), null);
  assert.equal(periodShown(), t('Last 7 days'));
  assert.equal(calls.length, 1);
  await pickPeriod('Custom');
  assert.deepEqual(
    ['start', 'end'].map((edge) => document.querySelector(`.mx-daterange-day[data-range="${edge}"]`).dataset.day),
    ['2026-09-07', '2026-09-13']
  );
  assert.deepEqual(
    [...document.querySelectorAll('.mx-daterange-clock .mx-select-value')].map((node) => node.textContent),
    [t('All day'), '00', t('All day'), '00'],
    'clock times stay optional; a range without them keeps whole days'
  );
  await act(async () => button('Apply').click());
  assert.deepEqual(calls.at(-1), { view: 'custom', startDay: '2026-09-07', endDay: '2026-09-13' });
  assert.equal(periodShown(), t('Custom'));
  assert.deepEqual(axisLabels(), ['Sep 7']);
  // A custom range pages by its own length instead of losing the arrows.
  const arrows = [...document.querySelectorAll('.stats-period-arrow')];
  assert.equal(arrows.length, 2);
  assert.equal(arrows[1].disabled, true, 'the newest page has no future to step into');
  await act(async () => arrows[0].click());
  assert.deepEqual(calls.at(-1), { view: 'custom', startDay: '2026-08-31', endDay: '2026-09-06' });
});
