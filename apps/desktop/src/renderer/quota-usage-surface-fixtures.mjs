import assert from 'node:assert/strict';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { CommandSurface } from './CommandSurface.tsx';
import { focusQuotaUsage, peekQuotaFocus } from './usage-surface-mode.ts';
import { prefetchQuotaUsage } from './quota-usage-cache.ts';
import { applyAccountUsageWindows } from './usage-dashboard-store.ts';
import { t } from './i18n.ts';
import { usageMoney } from './usage-format.ts';
import { quotaClock, quotaValue } from './quota-usage-model.ts';
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
// A five-hour Claude window opened at 13:00, read at 13:30 and 14:00, viewed at 14:30.
const opened = Date.parse('2026-09-30T13:00:00+09:00');
const resetAt = opened + 5 * HOUR;
const at = (hours, minutes = 0) => opened + hours * HOUR + minutes * MINUTE;
const now = at(1, 30);
const SPAN = { '5H': 5 * HOUR, '7D': 7 * 24 * HOUR };
function harness(context) {
  const { dom } = installTestDom(null, {
    html: '<!doctype html><html><body><main></main></body></html>',
    jsdom: { url: 'https://mixdog.test/' },
    expose: ['HTMLElement', 'Node', 'history'],
    actEnvironment: false,
  });
  const root = createRoot(document.querySelector('main'));
  context.after(async () => {
    await act(async () => root.unmount());
    dom.window.close();
  });
  return async (props) => act(async () => root.render(React.createElement(CommandSurface, props)));
}
function quotaWorld(
  context,
  {
    viewedAt = now,
    accounts = [{ id: 'default', label: 'Account 1' }],
    pool = { selectedId: null },
    readings,
    history = [],
    detail = {},
  }
) {
  context.mock.method(Date, 'now', () => viewedAt);
  const calls = [];
  const pages = [];
  const responses = [];
  const statsReads = [];
  // Holding the gate keeps window answers pending until it is released.
  const gate = { hold: false, release: null };
  const newest = (rows) => rows.reduce((best, row) => (row.ts > best.ts ? row : best));
  const windowAnswer = (question) => {
    const provider = question.provider || newest(readings).provider;
    const own = readings.filter((row) => row.provider === provider);
    const used = own.map((row) => row.account);
    const account = question.account || (used.includes(pool.selectedId) ? pool.selectedId : newest(own).account);
    const labels = own.filter((row) => row.account === account).map((row) => row.label);
    const label = labels.includes(question.window) ? question.window : labels.includes('7D') ? '7D' : labels.sort()[0];
    const reading = own.find((row) => row.account === account && row.label === label);
    const startMs = reading.resetAt - SPAN[label];
    const subscriptions = [...new Set(readings.map((row) => `${row.provider}\u0000${row.account}`))].map((key) => {
      const [p, a] = key.split('\u0000');
      const rank = accounts.findIndex((entry) => entry.id === a);
      return {
        provider: p,
        account: a,
        accountLabel: accounts[rank]?.label ?? a,
        accountRank: rank < 0 ? undefined : rank,
        accountInRoster: rank >= 0,
        windows: readings
          .filter((row) => row.provider === p && row.account === a)
          .map((row) => row.label)
          .sort(),
      };
    });
    const domain = { fromMs: startMs, toMs: reading.resetAt };
    const view = question.view;
    const extra = detail[`${provider}/${label}`] ?? {};
    if (view !== 'window')
      return {
        generatedAt: viewedAt,
        view,
        selection: { provider, account, label },
        subscriptions,
        period: { fromMs: viewedAt - 24 * HOUR, toMs: viewedAt },
        summary: extra.periodSummary ?? {},
        models: [],
        modelSeries: [],
        slots: [],
      };
    return {
      generatedAt: viewedAt,
      view,
      selection: { provider, account, label },
      subscriptions,
      period: { ...domain, ...(question.anchor ? { anchor: question.anchor } : {}) },
      domain,
      focus: {
        usedPct: reading.usedPct,
        resetAt: reading.resetAt,
        startMs,
        endMs: reading.resetAt,
        current: true,
        peak: reading.usedPct,
      },
      summary: {},
      points: [
        [startMs, 0, 1],
        [reading.ts, reading.usedPct, 1],
      ],
      models: [],
      modelSeries: [],
      slots: [],
      ...extra.window,
    };
  };
  const rowsOfHistory = (label) => (Array.isArray(history) ? history : (history[label] ?? []));
  const historyAnswer = (question) => {
    const from = question.page * 10;
    return {
      selection: { provider: question.provider, account: question.account, label: question.window },
      windows: rowsOfHistory(question.window).slice(from, from + 10),
      page: question.page,
      pageCount: Math.ceil(rowsOfHistory(question.window).length / 10),
    };
  };
  return {
    calls,
    pages,
    responses,
    statsReads,
    gate,
    api: {
      invokeCapability: async ({ capability, args = [] }) => {
        if (capability === 'getUsageStats') {
          statsReads.push(args[0]);
          return {
            value: {
              generatedAt: viewedAt,
              period: { view: 'hour', fromMs: viewedAt - 24 * HOUR, toMs: viewedAt },
              range: {},
              totals: {},
              providers: [],
              daily: [],
              hourly: [],
              coverage: {},
            },
          };
        }
        assert.equal(capability, 'getQuotaHistory');
        if (args[0]?.page != null) {
          pages.push(args[0]);
          return { value: historyAnswer(args[0]) };
        }
        calls.push(args[0]);
        if (gate.hold) await new Promise((resolve) => (gate.release = resolve));
        const value = windowAnswer(args[0]);
        responses.push(value);
        return { value };
      },
    },
  };
}
// The Claude five-hour window: opened at 13:00, no reading until 13:30 (10 %), 30 % at 14:00, held since; Opus took 20 points and Sonnet 10.
// Its half-hour slots: those that have started are read, the rest are still to come.
function claudeFiveHour(viewedAt) {
  const model = (name, consumed, tokens, costUsd) => ({
    model: name,
    consumed,
    turns: 1,
    input: tokens - 100,
    output: 100,
    cacheRead: 0,
    tokens,
    costUsd,
    outputTokensPerSecond: 50,
  });
  const opus = model('claude-opus-4-1', 20, 3300, 2.4);
  const sonnet = model('claude-sonnet-4-5', 10, 1100, 0.6);
  const slot = (index, fields) => ({
    fromMs: at(0, 30 * index),
    toMs: at(0, 30 * (index + 1)),
    future: at(0, 30 * index) >= viewedAt,
    ...fields,
  });
  const slots = [
    slot(0, { startPct: 0, endPct: 10, tokens: 1100, costUsd: 0.6, models: [sonnet] }),
    slot(1, { startPct: 10, endPct: 30, tokens: 3300, costUsd: 2.4, models: [opus] }),
    slot(2, { startPct: 30, endPct: 30, tokens: 0, costUsd: 0, models: [] }),
    ...[3, 4, 5, 6, 7, 8, 9].map((index) =>
      slot(index, { startPct: 30, endPct: 30, tokens: 0, costUsd: 0, models: [] })
    ),
  ];
  return {
    window: {
      focus: { usedPct: 30, resetAt, startMs: opened, endMs: resetAt, current: true, paced: true, peak: 30 },
      forecast: { fromMs: at(1), fromPct: 30, ratePerHour: 30, exhaustAt: at(3, 20), atResetPct: 100 },
      summary: { consumed: 30, costUsd: 3, estimatedTotalCostUsd: 3, costPerPercent: null },
      totals: { turns: 2, input: 4200, output: 200, tokens: 4400, costUsd: 3 },
      models: [opus, sonnet],
      modelSeries: [opus, sonnet].map((entry) => ({
        ...entry,
        key: entry.model,
        points: [
          [at(0), 0],
          [viewedAt, entry.consumed],
        ],
      })),
      points: [
        [at(0), 0, 1],
        [at(0, 30), 10, 2],
        [at(0, 45), 10, 1],
        [at(1), 30, 1],
        [viewedAt, 30, 1],
      ],
      slots,
    },
    periodSummary: { maxedOut: 0, consumed: 30 },
    history: [
      {
        key: String(opened),
        startMs: opened,
        endMs: resetAt,
        peak: 30,
        current: true,
        costUsd: 3,
        estimatedTotalCostUsd: 3,
        costPerPercent: null,
      },
    ],
  };
}
// A five-hour and a weekly Claude window, and a Codex one read earlier.
function quotaApi(context, { viewedAt = now } = {}) {
  const claude = { provider: 'anthropic-oauth', account: 'default' };
  const five = claudeFiveHour(viewedAt);
  return quotaWorld(context, {
    viewedAt,
    history: { '5H': five.history },
    detail: { 'anthropic-oauth/5H': five },
    readings: [
      { provider: 'openai-oauth', account: 'default', label: '5H', ts: at(0, 5), usedPct: 4, resetAt: at(4) },
      { ...claude, label: '5H', ts: at(1), usedPct: 30, resetAt },
      { ...claude, label: '7D', ts: at(1), usedPct: 12, resetAt: resetAt + 5 * 24 * HOUR },
    ],
  });
}
const tab = (label) => [...document.querySelectorAll('[role="tab"]')].find((node) => node.textContent === t(label));
const texts = (selector) => [...document.querySelectorAll(selector)].map((node) => node.textContent);
const seoulZone = (context) => {
  const previousZone = process.env.TZ;
  process.env.TZ = 'Asia/Seoul';
  context.after(() => {
    if (previousZone === undefined) delete process.env.TZ;
    else process.env.TZ = previousZone;
  });
};
async function openClaudeFiveHour(context) {
  seoulZone(context);
  const render = harness(context);
  const world = quotaApi(context);
  focusQuotaUsage({ provider: 'anthropic-oauth', window: '5H' });
  const props = { surface: 'stats', open: true, onClose() {}, api: world.api };
  await render(props);
  return { ...world, render, props };
}
/** A window where Mixdog's records moved the meter 20 % and the readings left `unattributed` % unassigned. */
async function openUnattributed(context, unattributed) {
  const render = harness(context);
  const model = { model: 'model-priced', consumed: 20, turns: 10, input: 1000, output: 100, tokens: 1100, costUsd: 10 };
  const { api } = quotaWorld(context, {
    viewedAt: at(2, 1),
    readings: [{ provider: 'anthropic-oauth', account: 'default', label: '5H', ts: at(2), usedPct: 25, resetAt }],
    detail: {
      'anthropic-oauth/5H': {
        window: {
          focus: { usedPct: 25, resetAt, startMs: opened, endMs: resetAt, current: true, peak: 25 },
          summary: { consumed: 20 + unattributed, costUsd: 10, outsideCostUsd: 0, costPerPercent: 0.5, unattributed },
          totals: { turns: 10, input: 1000, output: 100, tokens: 1100, costUsd: 10 },
          outside: 0,
          unattributed,
          models: [model],
          modelSeries: [
            {
              ...model,
              key: model.model,
              points: [
                [opened, 0],
                [at(0, 30), 20],
              ],
            },
            ...(unattributed > 0
              ? [
                  {
                    key: '',
                    part: 'unattributed',
                    points: [
                      [opened, 0],
                      [at(0, 30), unattributed],
                    ],
                  },
                ]
              : []),
          ],
          points: [
            [opened, 0, 1],
            [at(0, 30), 20 + unattributed, 1],
            [at(2), 25, 1],
          ],
          slots: [
            {
              fromMs: opened,
              toMs: at(0, 30),
              startPct: 0,
              endPct: 25,
              consumed: 20 + unattributed,
              tokens: 1100,
              models: [model],
              outside: 0,
              unattributed,
            },
          ],
        },
      },
    },
  });
  focusQuotaUsage('anthropic-oauth');
  await render({ surface: 'stats', open: true, onClose() {}, api });
  return [...document.querySelectorAll('.quota-table .stats-model-row')].filter(
    (row) => row.firstElementChild.textContent === t('Unattributed')
  );
}

export {
  HOUR,
  MINUTE,
  applyAccountUsageWindows,
  at,
  focusQuotaUsage,
  harness,
  now,
  openClaudeFiveHour,
  openUnattributed,
  opened,
  peekQuotaFocus,
  prefetchQuotaUsage,
  quotaApi,
  quotaClock,
  quotaValue,
  quotaWorld,
  resetAt,
  seoulZone,
  t,
  tab,
  texts,
  usageMoney,
};
