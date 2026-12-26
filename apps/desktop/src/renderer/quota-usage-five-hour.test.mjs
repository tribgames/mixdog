import assert from 'node:assert/strict';
import test from 'node:test';
import { act } from 'react';
import {
  at,
  focusQuotaUsage,
  harness,
  now,
  openClaudeFiveHour,
  openUnattributed,
  opened,
  quotaApi,
  quotaClock,
  quotaWorld,
  resetAt,
  t,
  texts,
  usageMoney,
} from './quota-usage-surface-fixtures.mjs';

test('the running window leads with what is left and its reset, then the allowance and an unvalued cost', async (context) => {
  const { calls, responses } = await openClaudeFiveHour(context);
  assert.deepEqual(calls.at(-1), { provider: 'anthropic-oauth', account: '', window: '5H', view: 'window' });
  assert.deepEqual(texts('.stats-card small'), [
    t('Remaining'),
    t('Until reset'),
    t('Allowance to reset'),
    t('Est. value'),
  ]);
  assert.deepEqual(texts('.stats-card > b'), ['70%', '3h 30m', t('{{percent}} an hour', { percent: '20%' }), '—']);
  assert.equal(
    document.querySelectorAll('.stats-card')[1].querySelector('em').textContent,
    quotaClock(resetAt, responses.at(-1).generatedAt)
  );
  const { summary } = responses.at(-1);
  assert.equal(summary.costPerPercent, null);
  const notEnough = t('Not enough measured usage to estimate.');
  assert.equal(document.querySelectorAll('.stats-card')[3].querySelector('em'), null, 'no rate is made up');
  assert.deepEqual(texts('.stats-note'), [notEnough], 'why it has no value reads once, under the row');
  assert.equal(document.querySelectorAll('.stats-card')[0].dataset.tone, 'danger');
});

test('the five-hour chart draws the measured line, the forecast, the models and the slots', async (context) => {
  const { responses } = await openClaudeFiveHour(context);
  assert.deepEqual(texts('.quota-mix li > b'), ['20%', '10%', '70%']);
  assert.equal(
    [...document.querySelectorAll('.quota-trend header *')].some((node) => node.textContent === t('Trend')),
    false,
    'only the visible Trend heading is gone'
  );
  assert.ok(document.querySelector('.quota-chart-unmeasured').getAttribute('d'));
  assert.ok(document.querySelector('.quota-chart-line').getAttribute('d'));
  assert.match(document.querySelector('.quota-chart-forecast').getAttribute('d'), /L666\.7,0\.0$/);
  assert.ok(document.querySelector('.quota-chart-pace'));
  const runsOut = t('Runs out {{time}}', { time: quotaClock(responses.at(-1).forecast.exhaustAt, now) });
  assert.equal(document.querySelector('.quota-chart').textContent.includes(runsOut), false);
  assert.equal(document.querySelector('.quota-chart-dot-target').getAttribute('aria-label'), runsOut);
  assert.equal(document.querySelectorAll('.quota-chart-stack').length, 2);
  assert.equal(document.querySelectorAll('.quota-legend li').length, 2);
  assert.equal(document.querySelectorAll('.quota-legend li > i[data-series]').length, 2);
  const axis = [...document.querySelectorAll('.quota-chart-axis span')];
  assert.deepEqual(
    axis.map((node) => Math.round(Number.parseFloat(node.style.left))),
    [20, 40, 60, 80, 30]
  );
  assert.equal(axis.at(-1).textContent, t('Now'));
  assert.equal(
    document.querySelector('.quota-chart-ahead').getAttribute('x'),
    document.querySelector('.quota-chart-now').getAttribute('x1'),
    'the time still to come is shaded from now'
  );
  assert.equal(document.querySelectorAll('.quota-chart-slots > *').length, 10);
  assert.equal(document.querySelectorAll('button.quota-chart-slot').length, 3, 'only elapsed slots open a card');
});

test('the five-hour table lists the subscription, its models and the window history', async (context) => {
  await openClaudeFiveHour(context);
  assert.equal(document.querySelector('.quota-table .stats-provider-row b').textContent, 'Claude');
  assert.deepEqual(texts('.quota-table .stats-share-cell'), ['30%', '20%', '10%']);
  assert.equal(document.querySelectorAll('.quota-table .stats-model-row').length, 2);
  assert.equal(document.querySelectorAll('.quota-history-table tbody tr').length, 1);
  assert.equal(document.querySelector('.quota-history-pager'), null, 'one page needs no pager');
  assert.match(document.querySelector('.quota-history-table').textContent, new RegExp(t('In progress')));
  assert.deepEqual(
    [...document.querySelector('.quota-history-table tbody tr').cells].slice(-3).map((cell) => cell.textContent),
    [usageMoney(3), '—', '—']
  );
});

test('the last-24-hours period reads the day the window rose in', async (context) => {
  const { calls } = await openClaudeFiveHour(context);
  const period = document.querySelector(`[role="combobox"][aria-label="${t('Period')}"]`);
  await act(async () => period.click());
  const menu = document.getElementById(period.getAttribute('aria-controls'));
  await act(async () =>
    [...menu.querySelectorAll('[role="option"]')].find((node) => node.textContent === t('Last 24 hours')).click()
  );
  assert.equal(calls.at(-1).view, 'hour');
  assert.deepEqual(texts('.stats-card small'), [t('Times maxed out'), t('Period usage'), t('Est. value'), t('Per 1%')]);
  assert.equal(document.querySelectorAll('.stats-card > b')[1].textContent, '30%');
});

test('subscription values distinguish recorded money, inferred outside use and their total', async (context) => {
  const render = harness(context);
  // Sixty priced requests ($30 of list-price value) moved the meter from 0 to 30 %; 30 % more came from outside Mixdog.
  const model = {
    model: 'model-priced',
    consumed: 30,
    turns: 60,
    input: 6000,
    output: 600,
    cacheRead: 0,
    tokens: 6600,
    costUsd: 30,
  };
  const { api } = quotaWorld(context, {
    viewedAt: at(2, 1),
    readings: [{ provider: 'anthropic-oauth', account: 'default', label: '5H', ts: at(2), usedPct: 60, resetAt }],
    history: [
      {
        key: String(opened),
        startMs: opened,
        endMs: resetAt,
        peak: 60,
        current: true,
        costUsd: 30,
        estimatedTotalCostUsd: 60,
        costPerPercent: 1,
      },
    ],
    detail: {
      'anthropic-oauth/5H': {
        window: {
          focus: { usedPct: 60, resetAt, startMs: opened, endMs: resetAt, current: true, peak: 60 },
          summary: { consumed: 30, costUsd: 30, outsideCostUsd: 30, estimatedTotalCostUsd: 60, costPerPercent: 1 },
          totals: { turns: 60, input: 6000, output: 600, tokens: 6600, costUsd: 30 },
          outside: 30,
          models: [model],
          slots: [
            {
              fromMs: opened,
              toMs: at(0, 30),
              startPct: 0,
              endPct: 15,
              tokens: 3300,
              costUsd: 15,
              estimatedTotalCostUsd: 30,
              models: [{ ...model, consumed: 15 }],
              outside: 15,
            },
          ],
        },
      },
    },
  });
  focusQuotaUsage('anthropic-oauth');
  await render({ surface: 'stats', open: true, onClose() {}, api });
  const cards = document.querySelectorAll('.stats-card');
  assert.match(cards[3].querySelector('b').textContent, /^\$/);
  const amount = Number(cards[3].querySelector('b').textContent.replace(/[^0-9.]/g, ''));
  assert.ok(amount > 95 && amount < 105, 'before 100%, the card shows the full-limit estimate');
  assert.equal(cards[3].querySelector('em').textContent, `${t('Per 1%')} ${usageMoney(1)}`);
  assert.ok(cards[3].querySelector('b').title.includes(`${t('Recorded value')}: ${usageMoney(30)}`));
  const outside = [...document.querySelectorAll('.quota-table .stats-model-row')].find(
    (row) => row.firstElementChild.textContent === t('Outside Mixdog')
  );
  assert.match(outside.lastElementChild.textContent, /^\$/);
  const total = Number(
    document.querySelector('.quota-table .stats-provider-row .stats-cost-cell').textContent.replace(/[^0-9.]/g, '')
  );
  assert.ok(total > 58 && total < 62, 'the period table still shows recorded $30 plus outside use');
  assert.match(document.querySelector('.quota-history-table tbody tr').cells[3].textContent, /^\$/);
  await act(async () => document.querySelector('button.quota-chart-slot').click());
  assert.ok(!document.querySelector('.stats-trend-detail-totals').textContent.includes('≈'));
});

test('points the readings cannot assign show as an unpriced Unattributed share', async (context) => {
  const [row, ...more] = await openUnattributed(context, 2.04);

  assert.equal(more.length, 0);
  assert.equal(row.cells[1].textContent, '2%');
  assert.deepEqual(
    [...row.cells].slice(2, -1).map((cell) => cell.textContent),
    ['', '', '', '', '', '', ''],
    'no requests, speed or tokens'
  );
  assert.equal(row.lastElementChild.textContent, '—', 'never priced');
  assert.equal(
    row.firstElementChild.title,
    t(
      "Meter moved across an unmeasured gap or within this meter's observed jitter range, so it cannot be assigned to Mixdog or outside use."
    )
  );
  assert.ok(document.querySelector('.quota-mix .stats-mix-bar [data-series="unattributed"]'));
  const legend = document.querySelector('.quota-mix li [data-series="unattributed"]').parentElement;
  assert.equal(legend.textContent, `${t('Unattributed')}2%`);
});

test("a slot's hover card lists the share its readings cannot assign beside its models", async (context) => {
  await openUnattributed(context, 2.04);

  await act(async () => document.querySelector('button.quota-chart-slot').click());

  const items = [...document.querySelectorAll('.stats-trend-detail li')].map((li) => li.textContent);
  assert.deepEqual(items, ['model-priced+20%', `${t('Unattributed')}+2%`]);
  const unattributed = document.querySelector('.stats-trend-detail li [data-series="unattributed"]').closest('li');
  assert.equal(
    unattributed.title,
    t(
      "Meter moved across an unmeasured gap or within this meter's observed jitter range, so it cannot be assigned to Mixdog or outside use."
    )
  );
});

test('the chart stacks the share its readings cannot assign as its own layer', async (context) => {
  await openUnattributed(context, 2.04);

  assert.deepEqual(
    [...document.querySelectorAll('.quota-chart-stack')].map((path) => path.dataset.series),
    ['0', 'unattributed']
  );
  assert.deepEqual(texts('.quota-legend li'), ['model-priced', t('Unattributed')]);
  assert.equal(document.querySelector('.quota-legend li:last-child > i').dataset.series, 'unattributed');
});

test('a window the readings fully assign shows no Unattributed share', async (context) => {
  assert.deepEqual(await openUnattributed(context, 0), []);
  assert.equal(document.querySelector('.quota-mix [data-series="unattributed"]'), null);
  assert.deepEqual(texts('.quota-legend li'), ['model-priced']);

  await act(async () => document.querySelector('button.quota-chart-slot').click());

  assert.ok(document.querySelector('.stats-trend-detail li'), 'the hover card is open');
  assert.equal(document.querySelector('.stats-trend-detail [data-series="unattributed"]'), null);
});

test('subscription usage lists Fast calls as a second model row marked Fast', async (context) => {
  const render = harness(context);
  const route = (fields) => ({ turns: 1, input: 100, output: 300, cacheRead: 0, tokens: 400, ...fields });
  const both = route({ model: 'model-both', outputTokensPerSecond: 150, consumed: 4 });
  const bothFast = route({
    model: 'model-both',
    speedTier: 'fast',
    outputTokensPerSecond: 300,
    consumed: 4,
    output: 600,
    tokens: 700,
  });
  const normal = route({ model: 'model-normal', outputTokensPerSecond: 150, consumed: 2 });
  const models = [both, bothFast, normal];
  const { api } = quotaWorld(context, {
    viewedAt: at(2, 1),
    readings: [{ provider: 'anthropic-oauth', account: 'default', label: '5H', ts: at(0, 40), usedPct: 10, resetAt }],
    detail: {
      'anthropic-oauth/5H': {
        window: {
          focus: { usedPct: 10, resetAt, startMs: opened, endMs: resetAt, current: true, peak: 10 },
          summary: { consumed: 10 },
          models,
          modelSeries: models.map((entry) => ({
            ...entry,
            key: entry.model,
            points: [
              [opened, 0],
              [at(2, 1), entry.consumed],
            ],
          })),
          slots: [{ fromMs: opened, toMs: at(0, 30), startPct: 0, endPct: 10, tokens: 1500, models }],
        },
      },
    },
  });
  focusQuotaUsage('anthropic-oauth');
  await render({ surface: 'stats', open: true, onClose() {}, api });
  const rows = [...document.querySelectorAll('.quota-table .stats-model-row')].filter(
    (row) => row.firstElementChild.textContent !== t('Outside Mixdog')
  );
  assert.equal(rows.length, 3);
  const names = rows.map((row) => row.cells[0].textContent);
  assert.equal(names.includes('model-both'), true);
  assert.equal(names.indexOf(`model-both · ${t('Fast')}`), names.indexOf('model-both') + 1);
  assert.equal(names.includes('model-normal'), true);
  const speed = (name) => rows[names.indexOf(name)].cells[3].textContent;
  // The chart legend and a slot's tooltip name the Fast entry too, never the internal key.
  const fastName = `model-both · ${t('Fast')}`;
  const legend = [...document.querySelectorAll('.quota-legend li')].map((li) => li.textContent);
  assert.ok(legend.includes(fastName), `legend: ${legend}`);
  let detail = '';
  for (const slot of document.querySelectorAll('button.quota-chart-slot')) {
    await act(async () => slot.click());
    detail = document.querySelector('.quota-chart-detail, .stats-trend-detail')?.textContent ?? '';
    if (detail.includes(fastName)) break;
  }
  assert.ok(detail.includes(fastName), `tooltip: ${detail}`);
  assert.equal(document.body.textContent.includes('\u0000'), false);
  assert.equal(speed('model-both'), '150');
  assert.equal(speed(`model-both · ${t('Fast')}`), '300');
  assert.equal(
    rows[names.indexOf(`model-both · ${t('Fast')}`)].querySelector('.model-route-label-fast').textContent,
    t('Fast')
  );
});

test('quota rows, series and a slot tooltip distinguish all three speeds of one model', async (context) => {
  const render = harness(context);
  const models = ['standard', 'fast', 'ultrafast'].map((speedTier) => ({
    model: 'model-a',
    speedTier,
    consumed: 1,
  }));
  const domain = { fromMs: opened, toMs: resetAt };
  const answer = {
    generatedAt: now,
    view: 'window',
    selection: { provider: 'anthropic-oauth', account: 'default', label: '5H' },
    subscriptions: [{ provider: 'anthropic-oauth', account: 'default', windows: ['5H'] }],
    period: domain,
    domain,
    points: [
      [opened, 0, 1],
      [now, 3, 1],
    ],
    models,
    modelSeries: models.map(({ model, speedTier }) => ({
      key: model,
      speedTier,
      points: [
        [opened, 0],
        [now, 1],
      ],
    })),
    slots: [{ ...domain, models, startPct: 0, endPct: 3 }],
  };
  const api = { invokeCapability: async () => ({ value: answer }) };
  focusQuotaUsage('anthropic-oauth');
  await render({ surface: 'stats', open: true, onClose() {}, api });
  const names = ['model-a', `model-a · ${t('Fast')}`, `model-a · ${t('Ultrafast')}`];
  assert.deepEqual(texts('.quota-table .stats-model-cell'), names);
  assert.deepEqual(texts('.quota-legend li'), names);
  const inks = [...document.querySelectorAll('.quota-legend [data-series]')].map((node) => node.dataset.series);
  assert.equal(new Set(inks).size, 3);
  await act(async () => document.querySelector('button.quota-chart-slot').click());
  assert.deepEqual(texts('.stats-trend-detail .usage-model-label'), names);
});

test('a hovered slot names who moved the meter in it', async (context) => {
  const render = harness(context);
  const { api } = quotaApi(context);
  focusQuotaUsage({ provider: 'anthropic-oauth', window: '5H' });
  await render({ surface: 'stats', open: true, onClose() {}, api });
  const slot = document.querySelectorAll('button.quota-chart-slot')[1];
  await act(async () => slot.dispatchEvent(new window.MouseEvent('mouseover', { bubbles: true })));
  const detail = document.querySelector('.stats-trend-detail');
  assert.ok(detail);
  assert.equal(slot.getAttribute('aria-expanded'), 'true');
  assert.equal(slot.getAttribute('data-tooltip'), '', 'the card is the hint; no second bubble');
  assert.equal(detail.querySelector('dd').textContent, '10% → 30%');
  assert.deepEqual(
    [...detail.querySelectorAll('li > b')].map((node) => node.textContent),
    ['+20%']
  );
  // Leaving the slots and crossing back into the chart's frame reopens nothing.
  const chart = document.querySelector('.quota-chart');
  await act(async () => document.querySelector('.stats-trend-detail button').click());
  await act(async () => chart.dispatchEvent(new window.MouseEvent('mouseover', { bubbles: true })));
  assert.equal(document.querySelector('.stats-trend-detail'), null, 'the frame alone never reopens the card');
});

test('the running slot keeps its whole span, read up to now and forecast after', async (context) => {
  const render = harness(context);
  // 14:40: the 14:30 slot is ten minutes old.
  const { api } = quotaApi(context, { viewedAt: at(1, 40) });
  focusQuotaUsage({ provider: 'anthropic-oauth', window: '5H' });
  await render({ surface: 'stats', open: true, onClose() {}, api });
  const slots = [...document.querySelectorAll('button.quota-chart-slot')];
  const running = slots.at(-1);
  assert.equal(running.style.flexBasis, slots[0].style.flexBasis, 'as wide as every other half hour');
  assert.equal(Math.round(Number.parseFloat(running.style.getPropertyValue('--quota-slot-elapsed'))), 33);
  await act(async () => running.dispatchEvent(new window.MouseEvent('mouseover', { bubbles: true })));
  const rows = [...document.querySelectorAll('.stats-trend-detail .quota-slot-split li')];
  assert.deepEqual(
    rows.map((row) => row.querySelector('span').textContent.split(' · ')[0]),
    [t('Used'), t('Forecast')]
  );
  // Read at 30 % since 14:00; 30 % an hour forecasts 60 % by the slot's end at 15:00.
  assert.deepEqual(
    rows.map((row) => row.querySelector('b').textContent),
    ['30% → 30%', '30% → 60%']
  );
  // The next slot has yet to start: moving onto it closes the card.
  await act(async () =>
    running.nextElementSibling.dispatchEvent(new window.MouseEvent('mouseover', { bubbles: true }))
  );
  assert.equal(document.querySelector('.stats-trend-detail'), null);
  // Each model's layer runs up to now.
  const nowAt = Number(document.querySelector('.quota-chart-now').getAttribute('x1'));
  assert.deepEqual(
    [...document.querySelectorAll('.quota-chart-stack')].map((path) =>
      Math.max(...[...path.getAttribute('d').matchAll(/[ML](-?[\d.]+),/g)].map((match) => Number(match[1])))
    ),
    [nowAt, nowAt]
  );
});
