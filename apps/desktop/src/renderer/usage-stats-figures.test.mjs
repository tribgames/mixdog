import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import { act } from 'react';
import { axisLabels, button, harness, restore, snapshot, t, usageMoney } from './usage-stats-surface-fixtures.mjs';

after(restore);

const PROVIDER_ROW = 'tr[data-usage-provider][data-heading]';
const MODEL_ROW = 'tr[data-usage-provider]:not([data-heading])';

test('unmeasured Cursor usage is not displayed as zero cache, zero hit rate or a confirmed cost', async (context) => {
  const render = harness(context);
  const stats = snapshot();
  const cursor = {
    ...stats.providers[0],
    provider: 'cursor-oauth',
    providerKind: 'oauth',
    input: null,
    output: 200,
    tokens: 200,
    cacheRead: null,
    cacheWrite: null,
    cacheHitRate: null,
    costUsd: 0,
    costCoverage: 0,
    unmeasuredTurns: 1,
    share: null,
  };
  stats.providers = [cursor];
  stats.totals = { ...cursor };
  await render({ data: { getUsageStats: stats }, request: async () => stats });
  const row = document.querySelector(PROVIDER_ROW);
  assert.equal(row.cells[1].textContent, '—');
  assert.equal(row.cells[2].textContent, '1');
  assert.equal(row.cells[3].textContent, '—');
  assert.equal(row.cells[4].textContent, '—');
  assert.equal(row.cells[5].textContent, '200');
  assert.equal(row.cells[6].textContent, '—');
  assert.equal(row.cells[7].textContent, '—');
  assert.equal(row.cells[8].textContent, '200');
  assert.equal(row.cells[9].textContent, '—');
  assert.equal(document.querySelectorAll('.stats-card > b')[2].textContent, '200');
  assert.equal(
    document
      .querySelector('.stats-surface')
      .textContent.includes(
        t(
          'Cursor does not report per-request input or cache usage. Context-derived historical inputs and costs are excluded; + marks incomplete totals.'
        )
      ),
    false
  );
});

test('a request counted by its part inside the period reads as a whole one', async (context) => {
  const render = harness(context);
  const stats = snapshot();
  stats.providers = [{ ...stats.providers[0], turns: 0.2 }];
  stats.totals = { ...stats.totals, turns: 21263.528 };
  await render({ data: { getUsageStats: stats }, request: async () => stats });
  const cards = [...document.querySelectorAll('.stats-card > b')].map((node) => node.textContent);
  assert.ok(cards.includes('21,264'), cards.join());
  assert.equal(document.querySelector(PROVIDER_ROW).cells[2].textContent, '1');
});

test('the API value card is the whole amount; the API cost card, its API-key part, is not called estimated or unbilled', async (context) => {
  const render = harness(context);
  const stats = snapshot();
  stats.providers.push({ ...stats.providers[0], provider: 'openai-oauth', providerKind: 'oauth', costUsd: 7 });
  Object.assign(stats.totals, { turns: 2, costUsd: 9 });
  await render({ data: { getUsageStats: stats }, request: async () => stats });
  const cards = [...document.querySelectorAll('.stats-card')];
  assert.equal(cards[0].textContent, `${t('API value')}$9.00`, 'the whole amount');
  assert.equal(cards[1].querySelector('b').textContent, '$2.00', 'the part billed through API keys');
  assert.equal(cards[1].querySelector('small').textContent, t('API cost'));
  assert.equal(cards[1].textContent.includes(t('Not billed')), false);
  assert.equal(document.querySelector('.stats-surface').textContent.includes('(estimated)'), false);
});

test('models start expanded, request counts lead numeric columns, and cache hits exclude writes', async (context) => {
  const render = harness(context);
  const stats = snapshot();
  stats.providers[0].models = [
    { ...stats.providers[0], model: 'audit-model-one', outputTokensPerSecond: 42.4 },
    { ...stats.providers[0], model: 'audit-model-two', sessions: null, costCoverage: 0, costUsd: 0 },
  ];
  await render({ data: { getUsageStats: stats }, request: async () => stats });
  assert.deepEqual(
    [...document.querySelectorAll('thead th')].map((th) => th.textContent),
    ['Provider', 'Share', 'Requests', 'tok/s', 'Input', 'Output', 'Cache hits', 'Hit rate', 'Tokens', 'API value'].map(
      (key) => t(key)
    )
  );
  assert.equal(document.querySelectorAll(MODEL_ROW).length, 2);
  assert.equal(document.querySelectorAll(MODEL_ROW)[0].cells[3].textContent, '42');
  const providerRow = document.querySelector(PROVIDER_ROW);
  assert.deepEqual(
    axisLabels(),
    ['03:00', '07:00', '11:00', '15:00', '19:00', '23:00'],
    'at most seven labels, counted back from the last hour'
  );
  assert.equal(providerRow.cells[2].textContent, '1');
  // Input = 1,000 fresh + 800 written to cache; the split lives in the tooltip.
  assert.equal(providerRow.cells[4].textContent, '1.8K');
  assert.match(providerRow.cells[4].title, /1K.*800/);
  assert.equal(providerRow.cells[6].textContent, '500');
  assert.equal(providerRow.cells[6].title, '');
  assert.deepEqual(
    [...document.querySelectorAll('.stats-mix li b')].map((node) => node.textContent),
    ['1.8K', '200', '500']
  );
  const unknown = document.querySelectorAll(MODEL_ROW)[1];
  assert.equal(unknown.cells[2].textContent, '1');
  assert.equal(unknown.cells[3].textContent, '—');
  assert.equal(unknown.cells[9].textContent, '—');
  for (const note of ['Not billed', 'Not an invoice', 'Cache excluded', 'per day']) {
    assert.equal(document.querySelector('.stats-surface').textContent.includes(t(note)), false);
  }
  const toggle = document.querySelector('button.mx-table-name');
  await act(async () => toggle.click());
  assert.equal(toggle.getAttribute('aria-expanded'), 'false');
  assert.equal(document.querySelectorAll(MODEL_ROW).length, 0);
  await act(async () => toggle.click());
  assert.equal(document.querySelectorAll(MODEL_ROW).length, 2);
});

test('a model used in Fast mode shows a second row marked Fast; a model used one way keeps one row', async (context) => {
  const render = harness(context);
  const stats = snapshot();
  stats.providers[0].models = [
    { ...stats.providers[0], model: 'both-modes', outputTokensPerSecond: 71.2 },
    { ...stats.providers[0], model: 'both-modes', fast: true, turns: 3, outputTokensPerSecond: 148.6 },
    { ...stats.providers[0], model: 'fast-only', fast: true, outputTokensPerSecond: 90 },
    { ...stats.providers[0], model: 'normal-only', outputTokensPerSecond: 42.4 },
  ];
  await render({ data: { getUsageStats: stats }, request: async () => stats });
  const rows = [...document.querySelectorAll(MODEL_ROW)];
  assert.deepEqual(
    rows.map((row) => row.cells[0].textContent),
    ['both-modes', `both-modes · ${t('Fast')}`, `fast-only · ${t('Fast')}`, 'normal-only']
  );
  assert.deepEqual(
    rows.map((row) => row.cells[3].textContent),
    ['71', '149', '90', '42']
  );
  assert.equal(rows[1].cells[2].textContent, '3');
  assert.equal(rows[1].cells[0].querySelector('.model-route-label-fast').textContent, t('Fast'));
  assert.equal(rows[1].cells[0].title, `both-modes · ${t('Fast')}`);
  for (const index of [0, 3]) assert.equal(rows[index].cells[0].querySelector('.model-route-label-fast'), null);
});

test('a rate over the measured requests alone says so, in the summary and on every row; a whole or unknown one does not', async (context) => {
  const render = harness(context);
  const stats = snapshot();
  const partial = { cacheHitRate: 0.9, turns: 3, unmeasuredTurns: 2 };
  Object.assign(stats.totals, partial);
  Object.assign(stats.providers[0], partial);
  stats.providers[0].models = [
    { ...stats.providers[0], model: 'partial' },
    { ...stats.providers[0], model: 'whole', unmeasuredTurns: 0 },
    { ...stats.providers[0], model: 'unknown', unmeasuredTurns: 3, cacheHitRate: null },
  ];
  await render({ data: { getUsageStats: stats }, request: async () => stats });
  const note = t('The rate covers only the calls whose usage was reported.');
  const shown = (node) => [node.textContent, node.title];
  assert.deepEqual(shown(document.querySelector('.stats-mix header span')), [`${t('Cache hit rate')} 90.0%`, note]);
  assert.deepEqual(
    [...document.querySelectorAll('tr[data-usage-provider]')].map((row) => shown(row.cells[7])),
    [
      ['90.0%', note],
      ['90.0%', note],
      ['90.0%', ''],
      ['—', ''],
    ]
  );
});

test('unpriced models appear only as actual rows of the selected period, with real counts and no separate list', async (context) => {
  const render = harness(context);
  const stats = snapshot();
  const route = stats.providers[0];
  const priced = { ...route, turns: 2, costUsd: 3, costKnownTurns: 2, model: 'priced-model' };
  const unpriced = {
    ...route,
    turns: 4,
    tokens: 900,
    input: 700,
    costUsd: 0,
    costKnownTurns: 0,
    model: 'custom-used-model',
  };
  stats.providers = [{ ...route, turns: 6, tokens: 2100, costUsd: 3, costKnownTurns: 2, models: [priced, unpriced] }];
  stats.totals = { ...stats.providers[0] };
  stats.unpricedModels = [{ provider: 'openai', model: 'custom-used-model', missingRates: ['input'] }];
  await render({ data: { getUsageStats: stats }, request: async () => stats });
  assert.equal(document.querySelector('.stats-unpriced'), null);
  const modelRows = [...document.querySelectorAll(MODEL_ROW)];
  assert.equal(modelRows.length, 2, 'only models used in the period are listed');
  const row = modelRows[1];
  assert.equal(row.cells[2].textContent, '4', 'request count is kept');
  assert.equal(row.cells[8].textContent, '900', 'token count is kept');
  assert.equal(row.cells[9].textContent, '—', 'unavailable price is not shown as zero');
  assert.equal(row.cells[9].title, t('Price unavailable'));
  assert.equal(modelRows[0].cells[9].textContent, '$3.00');
  assert.equal(modelRows[0].cells[9].title, '');
});

test('wholly unpriced cost chart says price unavailable, while actual zero-cost usage remains zero', async (context) => {
  const render = harness(context);
  const stats = snapshot();
  stats.hourly = [{ key: '09', turns: 1, tokens: 100, costUsd: 0, costKnownTurns: 0 }];
  await render({ data: { getUsageStats: stats }, request: async () => stats });
  await act(async () => button('API value').click());
  assert.equal(document.querySelector('.stats-trend-empty').textContent, t('Price unavailable'));
  assert.equal(usageMoney(null), '—');
  assert.equal(usageMoney(0), '$0.00');
  assert.equal(usageMoney(7585.29), '$7,585.29');
  assert.equal(usageMoney(0.000001), '$0.000001');
  assert.equal(usageMoney(0.0000001), '<$0.000001');
  const free = { ...stats, hourly: [{ ...stats.hourly[0], costKnownTurns: 1 }] };
  await render({ data: { getUsageStats: free }, request: async () => free });
  assert.equal(document.querySelector('.stats-trend-empty').textContent, `${t('API value')} $0.00`);
});

test('partial totals keep their amounts and price tooltip without trailing plus signs', async (context) => {
  const render = harness(context);
  const stats = snapshot();
  const grok = {
    ...stats.providers[0],
    provider: 'grok-oauth',
    providerKind: 'oauth',
    turns: 116,
    costCoverage: 2 / 116,
    costUsd: 1.037332,
    models: [],
  };
  grok.models = [{ ...grok, model: 'grok-deployment' }];
  stats.providers = [grok];
  stats.totals = { ...grok };
  stats.hourly = [
    {
      key: '09',
      label: '09:00',
      turns: 116,
      tokens: 1200,
      costUsd: 1.037332,
      costKnownTurns: 2,
      providers: [{ provider: grok.provider, costUsd: 1.037332 }],
    },
  ];
  await render({ data: { getUsageStats: stats }, request: async () => stats });
  assert.equal(document.querySelectorAll('.stats-card > b')[0].textContent, '$1.04');
  assert.equal(document.querySelector(PROVIDER_ROW).cells[9].textContent, '$1.04');
  assert.equal(document.querySelector(MODEL_ROW).cells[9].textContent, '$1.04');
  assert.equal(document.querySelector(PROVIDER_ROW).cells[9].title, t('Partial API value'));
  assert.equal(
    document
      .querySelector('.stats-surface')
      .textContent.includes(
        t('— means price unavailable; + marks a subtotal with unpriced usage. Subscription value is not an API bill.')
      ),
    false
  );
  await act(async () => button('API value').click());
  assert.equal(document.querySelector('.stats-trend-bar').getAttribute('aria-label'), '09:00 · $1.04');
  assert.equal(
    document.querySelector('.stats-trend header > span').textContent,
    `${t('Peak per {{interval}}', { interval: '1 hour' })} $1.04`
  );
  assert.equal(document.querySelector('.stats-surface').textContent.includes('+'), false);
  assert.equal(document.querySelector('.stats-trend-legend').textContent.includes(`Grok · ${t('OAuth')}`), true);
});
