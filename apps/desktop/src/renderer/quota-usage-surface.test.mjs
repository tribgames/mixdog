import assert from 'node:assert/strict';
import test from 'node:test';
import { act } from 'react';
import {
  HOUR,
  MINUTE,
  applyAccountUsageWindows,
  at,
  harness,
  now,
  quotaApi,
  quotaValue,
  quotaWorld,
  resetAt,
  t,
  tab,
  usageMoney,
} from './quota-usage-surface-fixtures.mjs';

test('subscription usage opens at once from its last answer, on the subscription shown last', async (context) => {
  const render = harness(context);
  const { calls, statsReads, gate, api } = quotaApi(context);
  window.localStorage.setItem('mixdog.desktop.usage-surface-mode.v1', 'quota');
  const props = { surface: 'stats', open: true, onClose() {}, api };
  await render(props);
  assert.equal(statsReads.length, 0, 'token statistics wait for their own tab');
  assert.equal(document.querySelector('.quota-subscription .mx-select-value').textContent, 'Claude');
  await act(async () => document.querySelector('.quota-subscription [role="combobox"]').click());
  await act(async () =>
    [...document.querySelectorAll('.mx-menu [role="option"]')].find((node) => node.textContent === 'Codex').click()
  );
  assert.deepEqual(calls.at(-1), { provider: 'openai-oauth', account: '', window: '7D', view: 'window' });
  assert.equal(document.querySelectorAll('.stats-card > b')[0].textContent, '96%');

  await render({ ...props, open: false });
  gate.hold = true;
  await render(props);
  // Codex has no weekly window here, so its five-hour one was shown — and is
  // asked for again, on the account in use.
  assert.deepEqual(calls.at(-1), { provider: 'openai-oauth', account: '', window: '5H', view: 'window' });
  assert.equal(document.querySelector('.quota-surface').dataset.loading, undefined, 'the last answer paints at once');
  assert.equal(document.querySelectorAll('.stats-card > b')[0].textContent, '96%');
  await act(async () => gate.release());

  await act(async () => tab('Token usage').click());
  assert.equal(statsReads.length, 1, 'the token tab reads its statistics when chosen');
});

test('the allowance to reset never spreads the rest past what is left', async (context) => {
  const render = harness(context);
  // The weekly resets in 12 h with 60 % left; the five-hour in 30 min with 60 % left.
  const reading = (label, usedPct, reset) => ({
    provider: 'anthropic-oauth',
    account: 'default',
    label,
    ts: now - 10 * MINUTE,
    usedPct,
    resetAt: reset,
  });
  const { api } = quotaWorld(context, {
    readings: [reading('7D', 40, now + 12 * HOUR), reading('5H', 40, now + 30 * MINUTE)],
  });
  window.localStorage.setItem('mixdog.desktop.usage-surface-mode.v1', 'quota');
  await render({ surface: 'stats', open: true, onClose() {}, api });
  assert.equal(document.querySelector('.quota-windows [aria-pressed="true"]').textContent, '7D');
  // Under a day left: 60 % over 12 h reads per hour, not 120 % a day.
  assert.equal(
    document.querySelectorAll('.stats-card > b')[2].textContent,
    t('{{percent}} an hour', { percent: '5%' })
  );
  await act(async () =>
    [...document.querySelectorAll('.quota-windows button')].find((node) => node.textContent === '5H').click()
  );
  // Under an hour left: the rest itself, not 120 % an hour.
  assert.equal(
    document.querySelectorAll('.stats-card > b')[2].textContent,
    t('{{percent}} an hour', { percent: '60%' })
  );
});

test('subscription usage follows the account in use when it switches', async (context) => {
  const render = harness(context);
  const reading = (account, ts, usedPct) => ({
    provider: 'anthropic-oauth',
    account,
    label: '7D',
    ts,
    usedPct,
    resetAt: resetAt + 5 * 24 * HOUR,
  });
  // Account 1 moved last, but the pool has Account 2 in use.
  const pool = { selectedId: 'work' };
  const { calls, api } = quotaWorld(context, {
    readings: [reading('work', at(0, 10), 100), reading('default', at(0, 20), 30)],
    accounts: [
      { id: 'default', label: 'Account 1' },
      { id: 'work', label: 'Account 2' },
    ],
    pool,
  });
  window.localStorage.setItem('mixdog.desktop.usage-surface-mode.v1', 'quota');
  const props = { surface: 'stats', open: true, onClose() {}, api };
  await render(props);
  const shownAccount = () => document.querySelector('.quota-account .mx-select-value').textContent;
  assert.equal(shownAccount(), 'Account 2', 'the account in use opens, not the one that moved last');
  assert.equal(document.querySelectorAll('.stats-card > b')[0].textContent, '0%');

  // The exhausted account is swapped out while the dialog is open.
  pool.selectedId = 'default';
  await act(async () => applyAccountUsageWindows('openai-oauth', undefined));
  assert.equal(shownAccount(), 'Account 2', "another provider's switch changes nothing");
  await act(async () => applyAccountUsageWindows('anthropic-oauth', undefined));
  assert.deepEqual(calls.at(-1), { provider: 'anthropic-oauth', account: '', window: '7D', view: 'window' });
  assert.equal(shownAccount(), 'Account 1');
  assert.equal(document.querySelectorAll('.stats-card > b')[0].textContent, '70%');

  // A reopening starts on the account in use again, whatever was picked before.
  await act(async () => document.querySelector('.quota-account [role="combobox"]').click());
  await act(async () =>
    [...document.querySelectorAll('.mx-menu [role="option"]')].find((node) => node.textContent === 'Account 2').click()
  );
  assert.equal(shownAccount(), 'Account 2');
  await render({ ...props, open: false });
  await render(props);
  assert.equal(shownAccount(), 'Account 1');
});

test('a limit window is valued at Mixdog’s own rate over the whole limit, outside use excluded', () => {
  // $40 of Mixdog requests and $30 of outside use; Mixdog's rate is $2 per point.
  const summary = { costUsd: 40, outsideCostUsd: 30, estimatedTotalCostUsd: 70, costPerPercent: 2 };
  assert.equal(quotaValue(summary, true), usageMoney(200), 'the same value before and after the meter reaches 100%');
  assert.equal(quotaValue(summary), usageMoney(70), 'calendar periods and history retain their actual totals');
  assert.equal(quotaValue({ ...summary, costPerPercent: null }, true), '—');
});
