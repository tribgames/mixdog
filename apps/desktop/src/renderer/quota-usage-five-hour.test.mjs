import assert from 'node:assert/strict';
import test from 'node:test';
import { act } from 'react';
import {
  at,
  focusQuotaUsage,
  harness,
  now,
  openUnattributed,
  opened,
  quotaWorld,
  resetAt,
  t,
  texts,
  usageMoney,
} from './quota-usage-surface-fixtures.mjs';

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
  assert.ok(cards[3].querySelector('b').title.includes(`${t('API value')} — Mixdog: ${usageMoney(30)}`));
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
