import assert from 'node:assert/strict';
import test from 'node:test';
import { act } from 'react';
import {
  HOUR,
  MINUTE,
  applyAccountUsageWindows,
  at,
  focusQuotaUsage,
  harness,
  now,
  peekQuotaFocus,
  prefetchQuotaUsage,
  quotaApi,
  quotaValue,
  quotaWorld,
  resetAt,
  seoulZone,
  t,
  tab,
  texts,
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
  assert.equal(document.querySelectorAll('.stats-card > b')[0].textContent, '4%');

  await render({ ...props, open: false });
  gate.hold = true;
  await render(props);
  // Codex has no weekly window here, so its five-hour one was shown — and is
  // asked for again, on the account in use.
  assert.deepEqual(calls.at(-1), { provider: 'openai-oauth', account: '', window: '5H', view: 'window' });
  assert.equal(document.querySelector('.quota-surface').dataset.loading, undefined, 'the last answer paints at once');
  assert.equal(document.querySelectorAll('.stats-card > b')[0].textContent, '4%');
  await act(async () => gate.release());

  await act(async () => tab('Token usage').click());
  assert.equal(statsReads.length, 1, 'the token tab reads its statistics when chosen');
});

test('subscription usage read ahead is read once and paints the dialog at once', async (context) => {
  const render = harness(context);
  const { calls, pages, gate, api } = quotaApi(context);
  // Boot reads ahead, and so does the usage flyout as it opens or a meter is hovered.
  prefetchQuotaUsage(api);
  prefetchQuotaUsage(api);
  await act(async () => {});
  assert.deepEqual(calls, [{ provider: '', account: '', window: '', view: 'window' }], 'one read serves both');
  assert.deepEqual(pages, [], 'paged history waits until the dialog opens');
  prefetchQuotaUsage(api);
  await act(async () => {});
  assert.deepEqual([calls.length, pages.length], [1, 0], 'fresh answers are not read ahead again');

  window.localStorage.setItem('mixdog.desktop.usage-surface-mode.v1', 'quota');
  gate.hold = true;
  await render({ surface: 'stats', open: true, onClose() {}, api });
  assert.equal(document.querySelector('.quota-surface').dataset.loading, undefined);
  assert.equal(document.querySelectorAll('.stats-card > b')[0].textContent, '12%');
  assert.deepEqual(
    pages,
    [{ provider: 'anthropic-oauth', account: 'default', window: '7D', page: 0 }],
    'opening the dialog loads the shown window history'
  );
  await act(async () => gate.release());
});

test('the window history pages ten windows at a time and opens the one clicked', async (context) => {
  const render = harness(context);
  // Twelve five-hour windows back to back, the n-th read once at n %; the last is open.
  const readAt = (index) => resetAt - (11 - index) * 5 * HOUR - 4 * HOUR;
  const windows = Array.from({ length: 12 }, (_, index) => ({
    key: String(readAt(index)),
    startMs: readAt(index) + 4 * HOUR - 5 * HOUR,
    endMs: readAt(index) + 4 * HOUR,
    peak: index + 1,
    current: index === 11,
  })).reverse();
  const { calls, pages, api } = quotaWorld(context, {
    readings: [
      {
        provider: 'anthropic-oauth',
        account: 'default',
        label: '5H',
        ts: readAt(11),
        usedPct: 12,
        resetAt: readAt(11) + 4 * HOUR,
      },
    ],
    history: windows,
  });
  focusQuotaUsage({ provider: 'anthropic-oauth', window: '5H' });
  await render({ surface: 'stats', open: true, onClose() {}, api });
  const peaks = () =>
    [...document.querySelectorAll('.quota-history-table tbody tr')].map((row) => row.cells[1].textContent);
  const pageText = () => document.querySelector('.quota-history-pager span').textContent;
  assert.ok(
    document.querySelector('.quota-history-table + .quota-history-pager'),
    'past ten windows a pager sits below'
  );
  assert.deepEqual(pages, [{ provider: 'anthropic-oauth', account: 'default', window: '5H', page: 0 }]);
  assert.deepEqual(peaks(), ['12%', '11%', '10%', '9%', '8%', '7%', '6%', '5%', '4%', '3%']);
  assert.equal(pageText(), '1 / 2');
  await act(async () => document.querySelector(`.quota-history-pager [aria-label="${t('Next')}"]`).click());
  assert.equal(pages.at(-1).page, 1);
  assert.deepEqual(peaks(), ['2%', '1%']);
  assert.equal(pageText(), '2 / 2');

  await act(async () => document.querySelectorAll('.quota-history-open')[1].click());
  assert.equal(calls.at(-1).anchor, String(readAt(0)), 'the oldest window opens');
  assert.equal(pageText(), '2 / 2', 'on the page it was picked from');
  const current = document.querySelectorAll('.quota-history-table tr[aria-current="true"]');
  assert.equal(current.length, 1, 'one window is marked as the open one');
  assert.equal(current[0].cells[1].textContent, '1%');
});

test('a provider meter opens its own subscription window', async (context) => {
  const render = harness(context);
  const { calls, api } = quotaApi(context);
  focusQuotaUsage({ provider: 'anthropic-oauth', window: '7D' });
  await render({ surface: 'stats', open: true, onClose() {}, api });
  assert.equal(peekQuotaFocus(), null, 'the request is consumed by the opening it asked for');
  assert.equal(tab('OAuth usage').getAttribute('aria-selected'), 'true');
  assert.deepEqual(calls[0], { provider: 'anthropic-oauth', account: '', window: '7D', view: 'window' });
  assert.equal(document.querySelector('.quota-windows [aria-pressed="true"]').textContent, '7D');
  assert.equal(document.querySelectorAll('.stats-card > b')[0].textContent, '12%');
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
    document.querySelectorAll('.stats-card > b')[1].textContent,
    t('{{percent}} an hour', { percent: '5%' })
  );
  await act(async () =>
    [...document.querySelectorAll('.quota-windows button')].find((node) => node.textContent === '5H').click()
  );
  // Under an hour left: the rest itself, not 120 % an hour.
  assert.equal(
    document.querySelectorAll('.stats-card > b')[1].textContent,
    t('{{percent}} an hour', { percent: '60%' })
  );
});

test('a subscription is listed once and its accounts are picked beside it', async (context) => {
  const render = harness(context);
  const reading = (provider, account, ts, usedPct) => ({
    provider,
    account,
    label: '7D',
    ts,
    usedPct,
    resetAt: resetAt + 5 * 24 * HOUR,
  });
  // Three Claude accounts: the second in use, the third moved after the first.
  const { calls, api } = quotaWorld(context, {
    readings: [
      reading('openai-oauth', 'default', at(0, 5), 4),
      reading('anthropic-oauth', 'default', at(0, 10), 30),
      reading('anthropic-oauth', 'spare', at(0, 20), 20),
      reading('anthropic-oauth', 'work', at(0, 30), 10),
    ],
    accounts: [
      { id: 'default', label: 'Account 1' },
      { id: 'work', label: 'Account 2' },
      { id: 'spare', label: 'Account 3' },
    ],
  });
  window.localStorage.setItem('mixdog.desktop.usage-surface-mode.v1', 'quota');
  await render({ surface: 'stats', open: true, onClose() {}, api });
  const picker = (name) => document.querySelector(`.quota-${name} [role="combobox"]`);
  const options = async (name) => {
    await act(async () => picker(name).click());
    const shown = texts('.mx-menu [role="option"]');
    await act(async () => picker(name).click());
    return shown;
  };
  const choose = async (name, label) => {
    await act(async () => picker(name).click());
    await act(async () =>
      [...document.querySelectorAll('.mx-menu [role="option"]')].find((node) => node.textContent === label).click()
    );
  };
  assert.equal(document.querySelector('.quota-subscription .mx-select-value').textContent, 'Claude');
  assert.equal(document.querySelector('.quota-account .mx-select-value').textContent, 'Account 2');
  assert.deepEqual(await options('subscription'), ['Claude', 'Codex'], 'each subscription once');
  assert.deepEqual(
    await options('account'),
    ['Account 2', 'Account 1', 'Account 3'],
    'the one shown, then the pool order'
  );

  await choose('account', 'Account 1');
  assert.deepEqual(calls.at(-1), { provider: 'anthropic-oauth', account: 'default', window: '7D', view: 'window' });
  assert.equal(document.querySelectorAll('.stats-card > b')[0].textContent, '30%');

  await choose('subscription', 'Codex');
  assert.deepEqual(
    calls.at(-1),
    { provider: 'openai-oauth', account: '', window: '7D', view: 'window' },
    'another subscription opens on its account in use'
  );
  assert.equal(document.querySelector('.quota-account'), null, 'one account needs no second choice');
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
  assert.equal(document.querySelectorAll('.stats-card > b')[0].textContent, '100%');

  // The exhausted account is swapped out while the dialog is open.
  pool.selectedId = 'default';
  await act(async () => applyAccountUsageWindows('openai-oauth', undefined));
  assert.equal(shownAccount(), 'Account 2', "another provider's switch changes nothing");
  await act(async () => applyAccountUsageWindows('anthropic-oauth', undefined));
  assert.deepEqual(calls.at(-1), { provider: 'anthropic-oauth', account: '', window: '7D', view: 'window' });
  assert.equal(shownAccount(), 'Account 1');
  assert.equal(document.querySelectorAll('.stats-card > b')[0].textContent, '30%');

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

test('the usage dialog header switches to subscription usage and opens there next time', async (context) => {
  seoulZone(context);
  const render = harness(context);
  const { calls, api } = quotaApi(context);
  const props = { surface: 'stats', open: true, onClose() {}, api };
  await render(props);
  const heading = document.querySelector('#command-surface-title');
  assert.equal(heading.textContent, t('Usage'), 'the dialog keeps its name');
  assert.equal(heading.className, 'sr-only', 'the tabs stand in for the visible title');
  assert.equal(tab('Token usage').getAttribute('aria-selected'), 'true');
  assert.equal(document.querySelector('.mixdog-settings__header [role="tablist"]'), tab('Token usage').parentElement);
  assert.equal(calls.length, 0, 'token usage never asks for quota history');
  await act(async () => tab('OAuth usage').click());
  assert.deepEqual(calls[0], { provider: '', account: '', window: '', view: 'window' });
  assert.equal(window.localStorage.getItem('mixdog.desktop.usage-surface-mode.v1'), 'quota');
  assert.deepEqual(JSON.parse(window.localStorage.getItem('mixdog.desktop.usage-quota-subscription.v1')), {
    provider: 'anthropic-oauth',
    window: '7D',
  });

  await render({ ...props, open: false });
  await render(props);
  assert.equal(tab('OAuth usage').getAttribute('aria-selected'), 'true', 'the last choice reopens');
});

test('subscription usage opens on the weekly window beside its selectors, every control on one row', async (context) => {
  seoulZone(context);
  const render = harness(context);
  const { api } = quotaApi(context);
  window.localStorage.setItem('mixdog.desktop.usage-surface-mode.v1', 'quota');
  await render({ surface: 'stats', open: true, onClose() {}, api });
  assert.ok(document.querySelector('.stats-controls > .quota-selectors + .stats-period'));
  assert.equal(document.querySelectorAll('.stats-controls').length, 1, 'one row of controls');
  // The limit windows are the app's segmented switch, and the period dropdown names the
  // served period between the stepper's arrows instead of a label of its own.
  assert.ok(document.querySelector('.quota-selectors > .mx-segmented.quota-windows'));
  const period = document.querySelector('.stats-period[data-merged]');
  assert.equal(period.querySelector('.stats-period-label'), null);
  assert.ok(period.querySelector('.stats-period-select'));
  assert.match(
    period.querySelector('.stats-period-select .mx-select-value').textContent,
    new RegExp(`^${t('Since last reset')} · \\S`)
  );
  assert.ok([...period.querySelectorAll('.stats-period-arrow')].every((node) => node.matches('.mx-icon-button')));
  assert.equal(document.querySelector('.quota-subscription .mx-select-value').textContent, 'Claude');
  await act(async () => document.querySelector('.quota-subscription [role="combobox"]').click());
  assert.deepEqual(texts('.mx-menu [role="option"]'), ['Claude', 'Codex'], 'the one shown, then the flyout order');
  await act(async () => document.querySelector('.quota-subscription [role="combobox"]').click());
  assert.deepEqual(texts('.quota-windows button'), ['5H', '7D']);
  assert.equal(document.querySelector('.quota-windows [aria-pressed="true"]').textContent, '7D', 'weekly opens first');
  assert.equal(document.querySelectorAll('.stats-card > b')[0].textContent, '12%');
  assert.equal(document.querySelectorAll('.stats-card > b')[1].textContent, t('{{percent}} a day', { percent: '17%' }));
});

/** `api`, whose reads that `fails` names are refused. */
const refusing = (api, fails) => ({
  invokeCapability: async (request) => {
    if (fails(request.args[0])) throw new Error('usage ledger is busy');
    return api.invokeCapability(request);
  },
});
const retry = () =>
  [...document.querySelectorAll('.stats-error button')].find((node) => node.textContent === t('Retry'));

test('a first read that fails ends the loading state with the error, and Retry reads again', async (context) => {
  const render = harness(context);
  const world = quotaApi(context);
  let down = true;
  const api = refusing(world.api, () => down);
  window.localStorage.setItem('mixdog.desktop.usage-surface-mode.v1', 'quota');
  await render({ surface: 'stats', open: true, onClose() {}, api });

  const surface = () => document.querySelector('.quota-surface');
  assert.deepEqual([surface().dataset.loading, surface().getAttribute('aria-busy')], [undefined, null]);
  assert.equal(surface().querySelector('.usage-skeleton'), null);
  assert.match(document.querySelector('.stats-error').textContent, new RegExp(t("Couldn't load usage.")));
  assert.equal(document.querySelector('.quota-empty'), null, 'a failed read is not "nothing recorded"');
  assert.equal(document.querySelector('.stats-card'), null, 'no figures stand in for what was not read');

  down = false;
  await act(async () => retry().click());
  assert.equal(document.querySelector('.stats-error'), null);
  assert.equal(document.querySelectorAll('.stats-card > b')[0].textContent, '12%');
});

test('a kept answer stays on screen while a newer one loads and when that read fails', async (context) => {
  const render = harness(context);
  const { gate, api: world } = quotaApi(context);
  let down = false;
  const api = refusing(world, (question) => down && question.page == null);
  window.localStorage.setItem('mixdog.desktop.usage-surface-mode.v1', 'quota');
  const props = { surface: 'stats', open: true, onClose() {}, api };
  await render(props);
  const used = () => document.querySelectorAll('.stats-card > b')[0].textContent;

  await render({ ...props, open: false });
  gate.hold = true;
  await render(props);
  assert.deepEqual([used(), document.querySelector('.quota-surface').dataset.loading], ['12%', undefined]);
  gate.hold = false;
  await act(async () => gate.release());

  await render({ ...props, open: false });
  down = true;
  await render(props);
  assert.equal(used(), '12%');
  assert.ok(retry(), 'the failed refresh says so beside the kept answer');
  down = false;
  await act(async () => retry().click());
  assert.deepEqual([used(), document.querySelector('.stats-error')], ['12%', null]);
});

test('a failed window history is read again by Retry', async (context) => {
  const render = harness(context);
  const { pages, api: world } = quotaApi(context);
  let down = true;
  const api = refusing(world, (question) => down && question.page != null);
  focusQuotaUsage({ provider: 'anthropic-oauth', window: '5H' });
  await render({ surface: 'stats', open: true, onClose() {}, api });
  assert.equal(document.querySelector('.quota-history'), null);

  down = false;
  await act(async () => retry().click());
  assert.equal(document.querySelector('.stats-error'), null);
  assert.deepEqual([pages.length, document.querySelectorAll('.quota-history-open').length], [1, 1]);
});

test('a remembered limit no longer reported opens on the one the core picks, and that one is remembered', async (context) => {
  const render = harness(context);
  const { calls, api } = quotaWorld(context, {
    readings: [
      {
        provider: 'anthropic-oauth',
        account: 'default',
        label: '7D',
        ts: at(1),
        usedPct: 12,
        resetAt: resetAt + 5 * 24 * HOUR,
      },
    ],
  });
  window.localStorage.setItem('mixdog.desktop.usage-surface-mode.v1', 'quota');
  const remembered = 'mixdog.desktop.usage-quota-subscription.v1';
  window.localStorage.setItem(remembered, JSON.stringify({ provider: 'anthropic-oauth', window: '5H' }));
  await render({ surface: 'stats', open: true, onClose() {}, api });

  assert.equal(calls[0].window, '5H');
  assert.deepEqual(texts('.quota-windows button'), ['7D']);
  assert.equal(document.querySelector('.quota-windows [aria-pressed="true"]').textContent, '7D');
  assert.equal(JSON.parse(window.localStorage.getItem(remembered)).window, '7D');
});
