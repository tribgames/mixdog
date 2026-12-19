import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test, { after } from 'node:test';
import { act } from 'react';
import {
  CommandSurface,
  HOVER_POPOVER_CLOSE_DELAY_MS,
  button,
  harness,
  i18next,
  periodShown,
  pickPeriod,
  resolveUsageTrendGrouping,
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
  assert.equal(document.querySelector('.stats-model-row').cells[8].textContent, '600');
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

test('all-history chart groups by year and labels the actual retained date range', async (context) => {
  const render = harness(context);
  const stats = snapshot('year');
  stats.range.firstDay = '2025-12-31';
  stats.daily = [
    { day: '2025-12-31', tokens: 100, turns: 1, costUsd: 1, costKnownTurns: 1 },
    { day: '2026-01-01', tokens: 200, turns: 1, costUsd: 2, costKnownTurns: 1 },
    { day: '2026-09-13', tokens: 300, turns: 1, costUsd: 3, costKnownTurns: 1 },
  ];
  await render({ data: { getUsageStats: snapshot() }, request: async () => stats });
  await pickPeriod('All');
  const bars = [...document.querySelectorAll('.stats-trend-bar')];
  assert.equal(bars.length, 2);
  assert.match(bars[0].getAttribute('aria-label'), /2025.*100/);
  assert.match(bars[1].getAttribute('aria-label'), /2026.*500/);
  assert.equal(periodShown(), t('All'));
  assert.deepEqual(
    [...document.querySelectorAll('.stats-trend footer span')].map((node) => node.textContent),
    ['2025-12-31', '2026-09-13']
  );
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
  assert.deepEqual(
    [...document.querySelectorAll('.stats-trend footer span')].map((node) => node.textContent),
    ['2026-06-16', '2026-09-13']
  );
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
  assert.deepEqual(
    [...document.querySelectorAll('.stats-trend footer span')].map((node) => node.textContent),
    ['2026-09-07', '2026-09-13']
  );
  // A custom range pages by its own length instead of losing the arrows.
  const arrows = [...document.querySelectorAll('.stats-period-arrow')];
  assert.equal(arrows.length, 2);
  assert.equal(arrows[1].disabled, true, 'the newest page has no future to step into');
  await act(async () => arrows[0].click());
  assert.deepEqual(calls.at(-1), { view: 'custom', startDay: '2026-08-31', endDay: '2026-09-06' });
});

test('clock menus portaled out of the custom editor keep it open for Escape and picks', async (context) => {
  const render = harness(context);
  const calls = [];
  const request = async (_capability, [options]) => {
    calls.push(options);
    return snapshot(options.view, 1200, options.anchor, {
      startDay: options.startDay,
      endDay: options.endDay,
      startTime: options.startTime,
    });
  };
  await render({ data: { getUsageStats: snapshot() }, request });
  await pickPeriod('Custom');
  const hour = document.querySelector('.mx-daterange-clock [role="combobox"]');
  const menu = () => document.getElementById(hour.getAttribute('aria-controls'));
  // The first Escape closes the open menu, not the editor around it.
  await act(async () => hour.click());
  await act(async () => menu().dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));
  assert.equal(menu(), null);
  assert.ok(document.querySelector('.stats-custom-range'), 'Escape in a clock menu keeps the editor open');
  // A real pointer presses before it clicks, on an option rendered in a body portal.
  await act(async () => hour.click());
  const option = [...menu().querySelectorAll('[role="option"]')].find((node) => node.textContent === '09');
  await act(async () => option.dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true })));
  await act(async () => option.click());
  assert.ok(document.querySelector('.stats-custom-range'), 'picking a clock time keeps the editor open');
  assert.equal(periodShown(), t('Custom'));
  assert.equal(hour.querySelector('.mx-select-value').textContent, '09');
  await act(async () => button('Apply').click());
  assert.deepEqual(calls.at(-1), { view: 'custom', startDay: '2026-09-12', endDay: '2026-09-13', startTime: '09:00' });
});

test('custom ranges pick the finest calendar unit that keeps the chart within thirty bars', async (context) => {
  assert.deepEqual(resolveUsageTrendGrouping('2026-09-01', '2026-09-30').grain, 'day');
  assert.deepEqual(resolveUsageTrendGrouping('2026-08-01', '2026-09-30').grain, 'week');
  assert.deepEqual(resolveUsageTrendGrouping('2024-11-06', '2026-09-14').grain, 'month');
  assert.deepEqual(resolveUsageTrendGrouping('2020-01-01', '2026-09-14').grain, 'year');
  assert.deepEqual(resolveUsageTrendGrouping('1990-01-01', '2026-09-14'), {
    grain: 'year',
    step: 2,
    firstYear: 1990,
    lastYear: 2026,
  });
  const render = harness(context);
  const calls = [];
  // React in this suite loads before the DOM exists, so date inputs cannot
  // be driven by events; the editor is seeded from the all-history range instead.
  const request = async (_capability, [options]) => {
    calls.push(options);
    const stats = snapshot(options.view, 1200, options.anchor, { startDay: options.startDay, endDay: options.endDay });
    if (options.view === 'year') stats.range.firstDay = '2024-11-06';
    if (options.view === 'custom') {
      stats.daily = [
        { day: '2024-11-06', tokens: 100, turns: 1, costUsd: 1, costKnownTurns: 1 },
        { day: '2025-02-28', tokens: 200, turns: 1, costUsd: 2, costKnownTurns: 1 },
        { day: '2026-09-13', tokens: 300, turns: 1, costUsd: 3, costKnownTurns: 1 },
      ];
    }
    return stats;
  };
  await render({ data: { getUsageStats: snapshot() }, request });
  await pickPeriod('All');
  await pickPeriod('Custom');
  const endDay = '2026-09-13'; // the snapshot clock's today
  // The calendar opens on the month holding the end of the seeded range; its
  // 2024 start is kept in state, not on screen.
  assert.equal(document.querySelector('.mx-daterange-day[data-range="end"]').dataset.day, endDay);
  await act(async () => button('Apply').click());
  assert.deepEqual(calls.at(-1), { view: 'custom', startDay: '2024-11-06', endDay });
  const bars = [...document.querySelectorAll('.stats-trend-bar')];
  assert.equal(bars.length, 3, 'months with usage; the 23-month span never exceeds the bar cap');
  assert.match(bars[0].getAttribute('aria-label'), /^2024-11.*100/);
  assert.match(bars[1].getAttribute('aria-label'), /^2025-02.*200/);
  assert.match(document.querySelector('.stats-trend header span').textContent, /month/);
  assert.deepEqual(
    [...document.querySelectorAll('.stats-trend footer span')].map((node) => node.textContent),
    ['2024-11-06', endDay]
  );
});

test('chart hover and click expose compact token totals and provider splits, with outside dismissal', async (context) => {
  const render = harness(context);
  const stats = snapshot();
  stats.providers[0] = { ...stats.providers[0], input: 600, output: 200, tokens: 800, costUsd: 1.5 };
  stats.providers.push({
    ...stats.providers[0],
    provider: 'anthropic-oauth',
    providerKind: 'oauth',
    input: 300,
    output: 100,
    tokens: 400,
    costUsd: 0.5,
  });
  stats.hourly[9] = {
    ...stats.hourly[9],
    turns: 2,
    costKnownTurns: 2,
    fromMs: new Date(2026, 8, 13, 9).getTime(),
    toMs: new Date(2026, 8, 13, 10).getTime(),
    providers: [
      { provider: 'openai', tokens: 800, turns: 1, costUsd: 1.5, costKnownTurns: 1 },
      { provider: 'anthropic-oauth', tokens: 400, turns: 1, costUsd: 0.5, costKnownTurns: 1 },
    ],
  };
  await render({ data: { getUsageStats: stats }, request: async () => stats });
  const bar = [...document.querySelectorAll('.stats-trend-bar')].find((node) =>
    node.getAttribute('aria-label').startsWith('09:00')
  );
  await act(async () => bar.dispatchEvent(new window.MouseEvent('mouseover', { bubbles: true })));
  const detail = document.querySelector('.stats-trend-detail');
  assert.ok(detail);
  assert.equal(bar.getAttribute('aria-expanded'), 'true');
  assert.equal(bar.hasAttribute('title'), false, 'the native tooltip must not cover the detail card');
  assert.deepEqual(
    [...detail.querySelectorAll('dd')].map((node) => node.textContent),
    ['1.2K', '$2.00', '2']
  );
  assert.deepEqual(
    [...detail.querySelectorAll('li > b')].map((node) => node.textContent),
    ['800', '400']
  );
  assert.match(detail.querySelector('.stats-trend-detail-heading').textContent, /Sep 13.*9:00.*10:00/);
  await act(async () => bar.click());
  await act(async () =>
    document
      .querySelector('.stats-trend-bars')
      .dispatchEvent(new window.MouseEvent('mouseout', { bubbles: true, relatedTarget: document.body }))
  );
  assert.ok(document.querySelector('.stats-trend-detail'), 'a clicked card remains pinned');
  await act(async () => document.body.dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true })));
  assert.equal(document.querySelector('.stats-trend-detail'), null);
  await act(async () => bar.click());
  assert.ok(document.querySelector('.stats-trend-detail'), 'tap/click opens the same card without hover');
  await act(async () => document.querySelector('.stats-trend-detail button').click());
  assert.equal(document.querySelector('.stats-trend-detail'), null);
  await act(async () => button('Cost').click());
  await act(async () => bar.click());
  assert.deepEqual(
    [...document.querySelectorAll('.stats-trend-detail li > b')].map((node) => node.textContent),
    ['$1.50', '$0.50']
  );
  await act(async () => button('Requests').click());
  await act(async () => bar.click());
  assert.deepEqual(
    [...document.querySelectorAll('.stats-trend-detail li > b')].map((node) => node.textContent),
    ['1', '1']
  );
});

test('a rolling-window refresh keeps the hovered bucket instead of renaming it', async (context) => {
  const render = harness(context);
  const stats = snapshot();
  // The server keys 24-hour buckets by absolute start time, so a read taken a
  // few minutes later carries the same 24 slots under brand-new keys.
  const rolled = (offsetMs) => ({
    ...stats,
    hourly: stats.hourly.map((bucket, hour) => ({
      ...bucket,
      key: String(new Date(2026, 8, 13, hour).getTime() + offsetMs),
      label: `${String(hour).padStart(2, '0')}:${String(offsetMs / 60000).padStart(2, '0')}`,
    })),
  });
  await render({ data: { getUsageStats: rolled(0) }, request: async () => stats });
  const bar = document.querySelectorAll('.stats-trend-bar')[9];
  await act(async () => bar.dispatchEvent(new window.MouseEvent('mouseover', { bubbles: true })));
  assert.ok(document.querySelector('.stats-trend-detail'));
  await render({ data: { getUsageStats: rolled(5 * 60 * 1000) }, request: async () => stats });
  assert.equal(document.querySelectorAll('.stats-trend-bar')[9], bar, 'the bars are reused, not rebuilt');
  assert.ok(document.querySelector('.stats-trend-detail'), 'the hovered bucket survives a background refresh');
  assert.equal(document.querySelector('.stats-trend-detail dd').textContent, '1.2K');
  assert.equal(document.querySelectorAll('.stats-trend-bar')[9].getAttribute('aria-label'), '09:05 · 1.2K');
});

test('a scroller that does not carry the chart never dismisses the hover card', async (context) => {
  const render = harness(context);
  const stats = snapshot();
  await render({ data: { getUsageStats: stats }, request: async () => stats });
  const bar = document.querySelectorAll('.stats-trend-bar')[9];
  await act(async () => bar.dispatchEvent(new window.MouseEvent('mouseover', { bubbles: true })));
  assert.ok(document.querySelector('.stats-trend-detail'));
  const elsewhere = document.createElement('div');
  document.body.append(elsewhere);
  context.after(() => elsewhere.remove());
  // A background transcript scrolls on every streamed token and cannot move
  // the bar the card hangs off.
  await act(async () => elsewhere.dispatchEvent(new window.Event('scroll')));
  assert.ok(document.querySelector('.stats-trend-detail'), 'an unrelated scroller leaves the card open');
  await act(async () => document.querySelector('.stats-trend-detail').dispatchEvent(new window.Event('scroll')));
  assert.ok(document.querySelector('.stats-trend-detail'), 'scrolling the card itself leaves it open');
  // The scroller around the chart moves the anchor, so the card still goes.
  await act(async () => document.querySelector('.stats-trend').dispatchEvent(new window.Event('scroll')));
  assert.equal(document.querySelector('.stats-trend-detail'), null);
});

test('a request-log time with a date stays inside its column (#310)', (context) => {
  const style = document.createElement('style');
  style.textContent = readFileSync(new URL('./desktop/28-usage-explorer.css', import.meta.url), 'utf8');
  const table = document.createElement('table');
  table.className = 'request-log-table';
  table.innerHTML = '<tbody><tr><td class="request-log-time">11. 2. 오후 07:08:12</td></tr></tbody>';
  document.head.append(style);
  document.body.append(table);
  context.after(() => {
    style.remove();
    table.remove();
  });
  const cell = window.getComputedStyle(table.querySelector('.request-log-time'));
  assert.equal(cell.overflow, 'hidden');
  assert.equal(cell.textOverflow, 'ellipsis');
});

test('chart hover detail cannot capture the pointer outside the bars, but pinned detail stays interactive', async (context) => {
  const render = harness(context);
  const style = document.createElement('style');
  style.textContent = readFileSync(new URL('./desktop/28-usage-explorer.css', import.meta.url), 'utf8');
  document.head.append(style);
  const stats = snapshot();
  await render({ data: { getUsageStats: stats }, request: async () => stats });
  const bar = document.querySelectorAll('.stats-trend-bar')[9];
  const enter = () => act(async () => bar.dispatchEvent(new window.MouseEvent('mouseover', { bubbles: true })));
  const leave = async () => {
    // A pointer-transparent card lets the surface behind it receive the pointer.
    await act(async () =>
      bar.dispatchEvent(
        new window.MouseEvent('mouseout', {
          bubbles: true,
          relatedTarget: document.body,
        })
      )
    );
    await act(async () => new Promise((resolve) => setTimeout(resolve, HOVER_POPOVER_CLOSE_DELAY_MS + 50)));
  };
  await enter();
  const detail = document.querySelector('.stats-trend-detail');
  assert.ok(detail);
  for (const node of [detail, ...detail.querySelectorAll('*')]) {
    assert.equal(
      window.getComputedStyle(node).pointerEvents,
      'none',
      'neither the hover card nor its children may extend the chart hover area'
    );
  }
  await leave();
  assert.equal(document.querySelector('.stats-trend-detail'), null);
  assert.equal(bar.getAttribute('aria-expanded'), 'false');

  await enter();
  await act(async () => bar.click());
  const pinned = document.querySelector('.stats-trend-detail');
  assert.equal(window.getComputedStyle(pinned).pointerEvents, 'auto');
  assert.equal(window.getComputedStyle(pinned.querySelector('button')).pointerEvents, 'auto');
  await leave();
  assert.equal(document.querySelector('.stats-trend-detail'), pinned);
  await act(async () => pinned.querySelector('button').click());
  assert.equal(document.querySelector('.stats-trend-detail'), null);
});

test('Korean chart hover uses the same K and M token units as the table, as every language does', async (context) => {
  const render = harness(context);
  const language = i18next.language;
  context.after(async () => {
    await i18next.changeLanguage(language);
  });
  await i18next.changeLanguage('ko');
  const stats = snapshot('hour', 135803667);
  stats.providers = [
    { ...stats.providers[0], provider: 'openai', tokens: 123456789, turns: 1000 },
    { ...stats.providers[0], provider: 'anthropic-oauth', tokens: 12345678, turns: 300 },
    { ...stats.providers[0], provider: 'xai', tokens: 1200, turns: 87 },
  ];
  stats.totals.turns = 1387;
  stats.hourly[9] = { ...stats.hourly[9], turns: 1387, providers: stats.providers };
  await render({ data: { getUsageStats: stats }, request: async () => stats });
  const bar = [...document.querySelectorAll('.stats-trend-bar')].find((node) =>
    node.getAttribute('aria-label').startsWith('09:00')
  );
  await act(async () => bar.dispatchEvent(new window.MouseEvent('mouseover', { bubbles: true })));
  assert.equal(document.querySelectorAll('.stats-card > b')[2].textContent, '135.8M');
  assert.equal(document.querySelector('.stats-trend-detail dd').textContent, '135.8M');
  assert.deepEqual(
    [...document.querySelectorAll('td.stats-total-cell')].map((node) => node.textContent),
    ['123.5M', '12.3M', '1.2K']
  );
  assert.deepEqual(
    [...document.querySelectorAll('.stats-trend-detail li > b')].map((node) => node.textContent),
    ['123.5M', '12.3M', '1.2K']
  );
  assert.equal(document.querySelectorAll('.stats-trend-detail dd')[2].textContent, '1,387');
  await act(async () => button('Requests').click());
  await act(async () => bar.click());
  assert.deepEqual(
    [...document.querySelectorAll('.stats-trend-detail li > b')].map((node) => node.textContent),
    ['1,000', '300', '87']
  );
});

test('Escape closes the chart detail before the owning statistics dialog', async (context) => {
  const render = harness(context, CommandSurface);
  let closed = 0;
  await render({
    surface: 'stats',
    open: true,
    onClose() {
      closed++;
    },
    api: {
      async invokeCapability() {
        return { value: snapshot() };
      },
    },
  });
  const bar = document.querySelector('.stats-trend-bar');
  await act(async () => bar.click());
  assert.ok(document.querySelector('.stats-trend-detail'));
  await act(async () => document.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));
  assert.equal(document.querySelector('.stats-trend-detail'), null);
  assert.equal(closed, 0);
  assert.ok(document.querySelector('.command-surface'));
});
