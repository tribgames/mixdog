import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { publishAutoEffort } from '../auto-effort-store.ts';
import { __resetMobileBackForTest } from '../mobile-back.ts';
import { figuresOfDay, LEAD, modelsOf, sharedFigures, sharedStatsHost } from '../test-support/shared-stats-fixture.mjs';
import { installTestDom } from '../test-support/test-dom.mjs';
import { waitFor } from '../test-support/wait-for.mjs';
import StatsWindow from './StatsWindow.tsx';

/** Opens the window at the size it has on a desktop, on the page of that name; `later` for the second one called so. */
async function open(t, { page, later = 0, loading = false, phone = false, width = 790, ...options } = {}) {
  const { root, document, window } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Element', 'CustomEvent', 'MutationObserver', 'history'],
    rootId: 'root',
  });
  if (phone) {
    document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
    __resetMobileBackForTest();
  }
  const size = (name, value) =>
    Object.defineProperty(window.HTMLElement.prototype, name, { configurable: true, get: () => value });
  size('clientWidth', width);
  size('clientHeight', 694);
  const host = sharedStatsHost(options);
  window.mixdogDesktop = host;
  publishAutoEffort({ autoEffort: { installed: true, enabled: true, ...options.modules?.autoEffort } });
  const opened = [];
  const toasts = [];
  window.addEventListener('mixdog:desktop-toast', ({ detail }) => toasts.push(detail.text));
  await act(async () =>
    root.render(
      React.createElement(StatsWindow, {
        onOpenSettings: (section) => opened.push(section),
        onClose: () => opened.push('closed'),
      })
    )
  );
  const all = (selector) => [...document.querySelectorAll(selector)];
  const settled = () => loading || waitFor(() => !document.querySelector('[aria-busy="true"]'));
  const click = async (element) => {
    await act(async () => element.dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true })));
    await settled();
  };
  const goTo = (name, at = 0) =>
    click(all('.pubstats-menu button').filter(({ textContent }) => textContent === name)[at]);
  await settled();
  if (page) await goTo(page, later);
  const texts = (selector) => all(selector).map(({ textContent }) => textContent.replaceAll('\n', ' ').trim());
  const close = () => act(async () => root.render(null));
  const text = () => document.body.textContent;
  return { host, opened, toasts, document, window, all, texts, click, goTo, close, text };
}

const pickOf = (all, name) => {
  const section = all('.pubstats-picks section').find((one) => one.querySelector('h3').textContent === name);
  return [...section.querySelectorAll('.pubstats-act')].map(({ textContent }) => textContent);
};
const pickButton = (all, label) =>
  all('.pubstats-picks button').find((one) => one.getAttribute('aria-label') === label);
const ASTRA = { provider: 'openai-oauth', model: 'gpt-6.3-astra', effort: 'high' };

test('Recommended models: one press sets the model for its agent alone, through what is connected', async (t) => {
  const { host, all, click, opened } = await open(t, { page: 'Recommended models' });
  assert.deepEqual(pickOf(all, 'Worker'), ['Apply']);
  await click(pickButton(all, 'Worker GPT-6.3 Astra Apply'));
  assert.deepEqual(host.calls, [['setAgentRoute', 'worker', { ...ASTRA, effortAuto: false }]]);
  await waitFor(() => pickOf(all, 'Worker')[0] === 'In use');
  assert.deepEqual(pickOf(all, 'Lead'), ['Apply', 'Apply', 'Connect']);
  await click(pickButton(all, 'Lead Claude Opus 5.6 Apply'));
  assert.equal(host.calls.length, 2);
  assert.equal(host.calls[1][0], 'setRoute');
  assert.equal(host.calls[1][1].model, 'claude-opus-5-6');
  await waitFor(() => pickOf(all, 'Lead')[0] === 'In use');
  await click(pickButton(all, 'Lead Gemini 4 Neon Connect'));
  assert.deepEqual(opened, ['closed', 'providers']);
});

test('web search that follows the main model can be set to a model it alone runs, which counts as usable', async (t) => {
  const row = { model: 'sonar-3', maker: 'google', effort: 'high', rank: 1, share: 100 };
  const [known] = modelsOf(['openai']);
  const { host, all, texts, click } = await open(t, {
    page: 'Recommended models',
    searchModels: [{ ...known, id: row.model, model: row.model, display: row.model }],
    answers: { 7: { figures: sharedFigures(7, { share: { 'web-search': { rows: [row] } } }) } },
  });
  await click(all('.pubstats-tools button').find((one) => one.getAttribute('aria-label') === 'Model'));
  await click(all('[role="option"]').find(({ textContent }) => textContent === 'Usable models'));
  assert.deepEqual(texts('.pubstats-picks .pubstats-act'), ['Apply']);
  await click(all('.pubstats-act button')[0]);
  assert.deepEqual(
    host.calls.map(([capability, { model }]) => [capability, model]),
    [['setWebSearchRoute', row.model]]
  );
});

test('of the usable models an agent is recommended those that it can use', async (t) => {
  const [known] = modelsOf(['openai']);
  const model = (id, more) => ({ ...known, id, model: id, display: id, ...more });
  const [plain, search] = [model('gpt-6.3-astra'), model('sonar-3')];
  const external = model('gemini-4-neon', { provider: 'acp-antigravity', runner: 'acp' });
  const rows = [plain, search, external].map(({ id }, at) => ({
    model: id,
    maker: 'google',
    share: 50 - at,
    rank: at + 1,
  }));
  const share = Object.fromEntries(['web-search', 'explore', 'worker'].map((id) => [id, { rows }]));
  const { all, texts, click } = await open(t, {
    page: 'Recommended models',
    agents: ['explore', 'worker'].map((id) => ({ id, label: id, custom: true, kind: null, route: LEAD })),
    models: [plain, external],
    searchModels: [search],
    answers: { 7: { figures: sharedFigures(7, { share }) } },
  });
  await click(all('.pubstats-tools button').find((one) => one.getAttribute('aria-label') === 'Model'));
  await click(all('[role="option"]').find(({ textContent }) => textContent === 'Usable models'));
  assert.deepEqual(texts('.pubstats-picks h3'), ['Web Search', 'explore', 'worker']);
  assert.deepEqual(
    all('.pubstats-picks section').map((one) => one.querySelectorAll('li').length),
    [1, 1, 2]
  );
  assert.deepEqual([...new Set(texts('.pubstats-picks .pubstats-act'))], ['Apply']);
});

test('the agents are the shipped ones the figures tell of, as the app names them, and none a person made', async (t) => {
  const row = { model: 'gpt-6.3-astra', maker: 'openai', effort: 'high', rank: 1 };
  const rowsOf = (...shares) => ({ rows: shares.map((share, index) => ({ ...row, model: `m-${index}`, share })) });
  const share = {
    all: rowsOf(100),
    lead: rowsOf(100),
    reviewer: rowsOf(100),
    explore: rowsOf(83.5, 16.5),
    worker: rowsOf(60, 20, 15, 5),
  };
  // As the core lists them: it has the shipped agents under `custom`, too.
  const agents = [
    { id: 'maintainer', label: 'Maintainer' },
    { id: 'explore', label: 'Explore' },
    { id: 'worker', label: 'Builder', custom: true, kind: null },
    { id: 'reviewer', label: 'Reviewer', custom: true, kind: null },
    { id: 'my-helper', label: 'My helper', custom: true, kind: 'agent' },
    { id: 'my-bot', label: 'My bot', custom: true, kind: 'bot' },
  ];
  const { all, texts, goTo, click } = await open(t, {
    agents,
    answers: { 7: { figures: sharedFigures(7, { share }) } },
  });
  assert.deepEqual(texts('.is-picks small > span:first-child'), ['Lead', 'Builder', 'Reviewer']);
  const recommended = texts('.is-picks b');
  await goTo('Recommended models');
  const firstOf = (name) =>
    all('.pubstats-picks section')
      .find((one) => one.querySelector('h3').textContent === name)
      .querySelector('li');
  for (const [at, name] of ['Lead', 'Builder', 'Reviewer'].entries())
    assert.ok(firstOf(name).textContent.includes(recommended[at]), `${name}: ${recommended[at]}`);
  assert.deepEqual(texts('.pubstats-picks h3'), ['Lead', 'Explore', 'Builder', 'Reviewer']);
  const shares = ['100%', '83.5%', '16.5%', '60.0%', '20.0%', '15.0%', '100%'];
  assert.deepEqual(texts('.pubstats-picks .pubstats-big'), shares);
  await goTo('Performance');
  await click(all('.pubstats-tools button').find(({ textContent }) => textContent.trim() === 'All agents'));
  assert.deepEqual(texts('[role="option"]'), ['All agents', 'Lead', 'Explore', 'Builder', 'Reviewer']);
});

/** Figures a server of another mind could send: every page stands all the same. */
const odd = (period) => {
  const none = [null, 7, 'x', [], {}, { model: '' }, { model: 'half' }, { provider: 'half' }, { id: 'half' }];
  const zero = { share: 0, rank: 1, move: null };
  const model = { model: 'constructor', maker: '__proto__' };
  const course = Array.from({ length: period }, (_, day) => (day % 3 ? 0 : 'x'));
  const tiers = Array.from({ length: 40 }, (_, index) => ({ tier: `t-${index}`, share: index ? 0 : 100 }));
  return sharedFigures(period, {
    share: {
      all: { rows: [...none, { ...model, ...zero, course }] },
      lead: { rows: [...none, { ...model, ...zero }] },
      worker: 7,
    },
    speed: {
      all: [
        ...none,
        { ...model, kept: null, taskMs: 0, tokS: 'x', efforts: [...none, { effort: 'constructor', kept: 0 }] },
      ],
      lead: [{ ...model, taskMs: 0, efforts: 7 }],
    },
    trend: [
      ...none,
      {
        ...{ ...model, kept: course, taskMs: course, tokS: course },
        efforts: [...none, ...['constructor', 'low'].map((effort) => ({ effort, kept: course, taskMs: [0] }))],
      },
    ],
    sweet: [...none, { ...model, sweet: 9 }, { model: 'x', sweet: 'low', efforts: [{ effort: 'low', kept: 0 }, 4] }],
    plans: {
      rows: [
        ...none,
        { provider: 'constructor', share: 9, tiers },
        { provider: 'openai', share: 91 },
        { provider: 'a"b]', share: 40, tiers: null },
      ],
    },
    few: { speed: 7, sweet: none },
    mix: { rows: [...none, { ...zero, share: 40 }, { members: [], ...zero }, { members: ['constructor'], ...zero }] },
    extensions: [...none, { id: 'constructor', on: 0, used: 0, rank: 1 }],
    connectors: { rows: [...none, { id: 'constructor', on: 0, used: 0, rank: 1 }] },
    value: [
      ...[...none, { provider: 'a"b]', tier: 'x', usd: 20, worth: 9, factor: 9 }],
      ...['x', 'y'].map((tier) => ({ provider: 'constructor', tier, usd: 0, worth: 0, factor: 0, course })),
    ],
  });
};

const pickNamed = (all, label) => all('.pubstats-tools button').find((one) => one.getAttribute('aria-label') === label);
/** Its last 7 days, also on a page that opens on more. */
const choose7Days = async ({ all, click }) => {
  await click(pickNamed(all, 'Period'));
  await click(all('[role="option"]')[0]);
};

test('every page offers the same periods after its other choices, opens on 7 days or its own and keeps the one that is chosen', async (t) => {
  const { host, all, texts, click } = await open(t);
  const pick = () => pickNamed(all, 'Period');
  const order = ['View', 'Model', 'Agent', 'Period'];
  const periods = ['Last 7 days', 'Last 30 days', 'Custom'];
  const opensOn = [];
  for (const button of all('.pubstats-menu button')) {
    await click(button);
    if (pick().textContent !== periods[0]) opensOn.push([button.textContent, pick().textContent]);
  }
  assert.deepEqual(
    opensOn,
    ['Share', 'Combinations', 'Value', 'Value over time'].map((name) => [name, 'Last 30 days'])
  );
  for (const period of periods.slice(0, 2)) {
    for (const [at, page] of texts('.pubstats-menu button').entries()) {
      await click(all('.pubstats-menu button')[at]);
      const places = all('.pubstats-tools button').map((one) => order.indexOf(one.getAttribute('aria-label')));
      assert.deepEqual([pick().textContent, places.at(-1), places], [period, 3, [...places].sort()], page);
      await click(pick());
      assert.deepEqual(texts('[role="option"]'), periods, page);
      await click(all('[role="option"]')[periods.indexOf(period)]);
    }
    await click(pick());
    await click(all('[role="option"]')[1]);
  }
  assert.deepEqual([...new Set(host.asked.map(([, span]) => span))], [7, 30]);
});

/** Chooses days with the picker of the period, as one presses them. */
async function chooseDays({ all, click }, ...days) {
  await click(pickNamed(all, 'Period'));
  await click(all('[role="option"]').find(({ textContent }) => textContent === 'Custom'));
  for (const day of days) await click(all(`[data-day="${day}"]`)[0]);
  if (days.length) await click(all('form button[type="submit"]')[0]);
}

test('days one chooses are read once each, and drawn when all of them are there', async (t) => {
  // In another year the days are written with theirs.
  t.mock.timers.enable({ apis: ['Date'], now: Date.parse('2026-12-24T12:00:00Z') });
  const arrive = {};
  const answers = Object.fromEntries(
    ['2026-12-21', '2026-12-22', '2026-12-23'].map((day) => [day, new Promise((resolve) => (arrive[day] = resolve))])
  );
  const window = await open(t, { page: 'Performance', answers });
  const { host, all, texts, goTo } = window;
  const asked = () => host.asked.splice(0).map(([, span]) => span);
  const send = (day, kept) => {
    const speed = { all: [{ model: 'm', maker: 'openai', efforts: [{ effort: 'low', kept }] }] };
    return act(async () => arrive[day]({ figures: kept && figuresOfDay(day, { speed }) }));
  };
  asked();
  // `click` waits until nothing loads: here that is what is looked at.
  const press = (element) =>
    act(async () => element.dispatchEvent(new window.window.MouseEvent('click', { bubbles: true, cancelable: true })));
  const loading = () => all('.pubstats-body[data-loading]').length;
  await chooseDays({ all, click: press }, '2026-12-23', '2026-12-21');
  assert.deepEqual([asked(), loading()], [[1, '2026-12-21', '2026-12-22', '2026-12-23'], 1]);
  await send('2026-12-23', 70);
  await send('2026-12-21', 80);
  assert.equal(loading(), 1, 'a day is still to come');
  await send('2026-12-22');
  assert.deepEqual([loading(), texts('.pubstats-row')], [0, ['1MLow75%————']], 'the median of the days with a report');
  const period = () => texts('.pubstats-period')[0].replaceAll(/\s/g, ' ');
  assert.deepEqual([period(), all('form').length], ['CustomDec 21 – 23', 0]);

  await chooseDays({ all, click: press }, '2026-12-22', '2026-12-23');
  assert.deepEqual(asked(), [], 'days that are over are held, and the one-day file was just asked for');
  assert.deepEqual([loading(), period()], [0, 'CustomDec 22 – 23']);
  await goTo('Share');
  assert.equal(all('.pubstats-moved').length, 0);

  await chooseDays({ all, click: press }, '2026-12-23', '2026-12-23');
  await goTo('Daily trends');
  assert.equal(all('.pubstats-line').length, 0);
  assert.match(texts('.pubstats-frame')[0], /70%LowDec 23$/, 'one day has its figure, and no curve');
});

test('the days to choose from end before the open day of the one-day file, whichever file comes first', async (t) => {
  let arrive;
  const week = sharedFigures(7, { to: '2026-12-23', firstDay: '2026-12-21' });
  const answers = {
    1: new Promise((resolve) => (arrive = resolve)),
    7: { figures: week },
    '2026-12-23': {},
  };
  const { host, window, all, texts, click } = await open(t, { page: 'Performance', answers });
  await click(pickNamed(all, 'Period'));
  await click(all('[role="option"]').find(({ textContent }) => textContent === 'Custom'));
  assert.equal(all('form [type="submit"]')[0].disabled, true, 'the 7-day file does not say which day is open');
  await act(async () => arrive({ figures: sharedFigures(1) }));
  await waitFor(() => !all('form [type="submit"]')[0].disabled);
  assert.deepEqual(freeDays(all), ['2026-12-21', '2026-12-22', '2026-12-23']);

  host.asked.length = 0;
  for (const day of ['2026-12-23', '2026-12-23']) await click(all(`[data-day="${day}"]`)[0]);
  await click(all('form button[type="submit"]')[0]);
  assert.deepEqual(
    host.asked.map(([, span]) => span),
    ['2026-12-23'],
    'yesterday has its own file'
  );
  assert.deepEqual([texts('.pubstats-empty').length, texts('.pubstats-row')], [1, []], 'a day without figures');
  assert.doesNotMatch(window.document.body.textContent, /Not connected/);
});

test('the open picker stays as it is when the other files come and the day turns', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: Date.parse('2026-12-24T12:00:00Z') });
  let arrive;
  const answers = { 7: new Promise((resolve) => (arrive = resolve)) };
  const { document, window, all } = await open(t, { page: 'Performance', loading: true, answers });
  const press = (element) =>
    act(async () => element.dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true })));
  await press(pickNamed(all, 'Period'));
  await press(all('[role="option"]').find(({ textContent }) => textContent === 'Custom'));
  await waitFor(() => !all('form [type="submit"]')[0].disabled);
  assert.deepEqual(freeDays(all), ['2026-12-21', '2026-12-22', '2026-12-23']);
  const [picker] = all('.mx-daterange');
  await press(all('[data-day="2026-12-22"]')[0]);
  await act(async () => arrive({ figures: sharedFigures(7, { to: '2026-12-23' }) }));
  answers[1] = { figures: sharedFigures(1, { to: '2026-12-25' }) };
  t.mock.timers.setTime(Date.parse('2026-12-25T00:10:00Z'));
  await act(async () => document.dispatchEvent(new window.Event('visibilitychange')));
  await waitFor(() => freeDays(all).includes('2026-12-24'));
  assert.equal(all('.mx-daterange')[0], picker);
  await press(all('[data-day="2026-12-24"]')[0]);
  assert.deepEqual(edgesOf(all), ['2026-12-22', '2026-12-24'], 'the first press still counts');
});

test('a day without a file is asked for until an answer comes that is too late for one, and `1.json` only by the picker', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: Date.parse('2026-12-24T00:05:00Z') });
  const answers = { '2026-12-23': {} };
  const opened = await open(t, { page: 'Performance', answers });
  const { host, document, window, all, texts } = opened;
  await chooseDays(opened, '2026-12-23', '2026-12-23');
  assert.equal(texts('.pubstats-empty').length, 1);
  const lookAt = async (time) => {
    host.asked.length = 0;
    t.mock.timers.setTime(Date.parse(time));
    await act(async () => document.dispatchEvent(new window.Event('visibilitychange')));
    return host.asked.map(([, span]) => span);
  };
  const speed = { all: [{ model: 'm', maker: 'openai', kept: 40 }] };
  answers['2026-12-23'] = { figures: figuresOfDay('2026-12-23', { speed }) };
  assert.deepEqual(await lookAt('2026-12-25T10:00:00Z'), ['2026-12-23']);
  await waitFor(() => texts('.pubstats-row .pubstats-big')[0] === '40%');
  assert.deepEqual(await lookAt('2026-12-25T11:00:00Z'), []);
  assert.equal(all('.pubstats-empty').length, 0);
});

test('the days to choose from begin with the first that any file names, and where there are none the picker says why', async (t) => {
  const answers = { 1: { unreachable: true } };
  const { all, texts, click } = await open(t, { answers });
  await chooseDays({ all, click });
  const said = () => [texts('form [role="status"]'), freeDays(all).length, all('form [type="submit"]')[0].disabled];
  assert.deepEqual(said(), [['Not connected'], 0, true]);
  answers[1] = {};
  const choose = async (name) => {
    await click(pickNamed(all, 'Period'));
    await click(all('[role="option"]').find(({ textContent }) => textContent === name));
  };
  await choose('Last 7 days');
  await choose('Custom');
  assert.deepEqual(said(), [['Collecting data'], 0, true], 'it is asked for again when the picker opens');
  answers[30] = { figures: sharedFigures(30, { firstDay: '2026-12-22' }) };
  await choose('Last 30 days');
  await choose('Custom');
  assert.deepEqual([freeDays(all), texts('form [role="status"]')], [[], ['Collecting data']]);
  answers[1] = { figures: sharedFigures(1, { firstDay: '2026-12-23' }) };
  await choose('Last 7 days');
  await choose('Custom');
  assert.deepEqual([freeDays(all), texts('form [role="status"]')], [['2026-12-22', '2026-12-23'], []]);
});

const freeDays = (all) => all('[data-day]:not(:disabled)').map(({ dataset }) => dataset.day);
const edgesOf = (all) => ['start', 'end'].map((edge) => all(`[data-range="${edge}"]`)[0]?.dataset.day);

test('an older server names the days there are to choose from, and Escape closes the picker, not the window', async (t) => {
  const { document, window, all, click, opened } = await open(t);
  await chooseDays({ all, click });
  assert.deepEqual(freeDays(all), ['2026-12-21', '2026-12-22', '2026-12-23']);
  assert.deepEqual(edgesOf(all), ['2026-12-21', '2026-12-23'], 'the last week, as far as there are days');
  const leave = new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true });
  assert.equal(document.activeElement.dataset.day, '2026-12-21');
  await act(async () => document.activeElement.dispatchEvent(leave));
  await waitFor(() => document.activeElement === pickNamed(all, 'Period'));
  assert.deepEqual([all('form').length, opened], [0, []]);
  assert.equal(pickNamed(all, 'Period').textContent, 'Last 7 days');
});

test('ninety days at the most can be chosen at once, from the first that has figures', async (t) => {
  const answers = { 1: { figures: sharedFigures(1, { firstDay: '2026-09-20' }) } };
  const { all, click } = await open(t, { answers });
  await chooseDays({ all, click });
  assert.deepEqual(edgesOf(all), ['2026-12-17', '2026-12-23']);
  const back = () => click(all('form button').find((one) => one.getAttribute('aria-label') === 'Previous month'));
  const tabbed = () => all('[data-day][tabindex="0"]').map(({ disabled, dataset }) => [disabled, dataset.day]);
  await click(all('[data-day="2026-12-23"]')[0]);
  for (const day of ['2026-11-01', '2026-10-01', '2026-09-25']) {
    await back();
    assert.deepEqual(tabbed(), [[false, day]], 'Tab reaches one day of every month');
  }
  assert.equal(freeDays(all)[0], '2026-09-25', 'ninety days with the one that was pressed');
  await click(all('[data-day="2026-09-25"]')[0]);
  assert.equal(freeDays(all)[0], '2026-09-20');
});

test('performance has the columns its agent has a figure in with any model, whichever models are chosen', async (t) => {
  const [first, second] = sharedFigures().share.all.rows;
  const speed = {
    all: [{ ...first, kept: 84, taskMs: 400_000 }],
    reviewer: [
      { ...first, taskMs: 400_000, taskLimit: 2 },
      { ...second, taskMs: 300_000 },
    ],
  };
  const share = { all: { rows: [first, second] }, reviewer: { rows: [first, second] } };
  const agents = [{ id: 'reviewer', label: 'Reviewer', custom: true, kind: null }];
  const answers = { 7: { figures: sharedFigures(7, { speed, share }) } };
  const { all, texts, click } = await open(t, { page: 'Performance', agents, answers });
  const choose = async (label, name) => {
    await click(pickNamed(all, label));
    await click(all('[role="option"]').find(({ textContent }) => textContent === name));
  };
  const facts = ['Code kept', 'Limit per task', 'Time per task', 'Tokens per task', 'tok/s'];
  assert.deepEqual(texts('.pubstats-sort'), facts, 'of all agents each has its place');
  await choose('Agent', 'Reviewer');
  assert.deepEqual(texts('.pubstats-sort'), ['Limit per task', 'Time per task']);
  await choose('Model', 'OpenAI');
  assert.deepEqual([texts('.pubstats-sort'), all('.pubstats-row').length], [['Limit per task', 'Time per task'], 1]);
});

test('a model and a plan have one figure, place and rounding on every page and card', async (t) => {
  const [first, second, third] = sharedFigures().share.all.rows;
  const rows = [
    { ...first, share: 44.86, move: 0, course: [49.1, 44, 45, 44, 44, 45, 44.8] },
    { ...second, share: 38.96, move: 1, course: [34.7, 40, 39, 38, 41, 40, 39] },
    { ...third, share: 16.18, move: -1, course: [16.2, 16, 16, 18, 15, 15, 16.2] },
  ];
  // Neither the figure of a model altogether nor any day of the curves is that of the row.
  const kept = [84, 91, 62];
  const effortsOf = (at) => [
    { effort: 'low', kept: kept[at] - 40, taskMs: 1000 },
    { effort: 'high', kept: kept[at], taskMs: 400_000 },
  ];
  const days = [70, 71, 72, 73, 74, 75, 76];
  const plan = { provider: 'openai', tier: 'plus', usd: 20, worth: 561, factor: 28.04, course: days };
  const figures = sharedFigures(7, {
    share: { all: { rows }, lead: { rows } },
    speed: { all: rows.map((row, at) => ({ ...row, kept: 99, taskMs: 9000, efforts: effortsOf(at) })) },
    trend: rows.map(({ model, maker }) => ({ model, maker, kept: days })),
    value: [plan, { ...plan, provider: 'anthropic', tier: 'max', usd: 100, worth: 5000, factor: 50 }],
    plans: {
      rows: [
        { provider: 'anthropic', share: 71.46, tiers: [{ tier: 'max', share: 100 }] },
        { provider: 'openai', share: 28.54, tiers: [{ tier: 'plus', share: 100 }] },
      ],
    },
  });
  const { window, all, texts, click, goTo } = await open(t, { answers: { 7: { figures } } });
  await choose7Days({ all, click });
  /** The words of the row or card that tells of it, one after the other. */
  const wordsOf = (selector, name) => {
    const found = all(selector).find(({ textContent }) => textContent.includes(name));
    const walker = window.document.createTreeWalker(found, 4);
    const words = [];
    while (walker.nextNode()) words.push(walker.currentNode.data.trim());
    return words.filter(Boolean).join(' ');
  };
  const placeOf = (selector, name) => all(selector).findIndex(({ textContent }) => textContent.includes(name));
  const MODEL = 'GPT-6.3 Astra';
  assert.equal(wordsOf('.is-fact', 'Best kept code'), `Best kept code 91 % ${MODEL} High`);
  assert.equal(wordsOf('.is-fact', 'Rising'), `Rising +4.3 pts ${MODEL}`);
  assert.equal(wordsOf('.is-share li', MODEL), `${MODEL} 39.0%`, 'of the last day');
  assert.equal(placeOf('.is-share li', MODEL), 1);
  const amounts = '$129 a week $561 a month';
  assert.equal(wordsOf('.is-value li', 'ChatGPT'), `28× ChatGPT Plus ${amounts}`);
  assert.deepEqual(texts('.is-value b'), ['50×', '28×']);
  assert.equal(wordsOf('.is-plans li', 'OpenAI'), 'OpenAI 28.5%');
  await goTo('Share');
  assert.equal(wordsOf('.pubstats-row', MODEL), `2 + 1 ${MODEL} 39.0%`);
  await goTo('Recommended models');
  assert.equal(wordsOf('.pubstats-picks li', MODEL), `2 ${MODEL} High 39.0% Apply`);
  await goTo('Performance');
  assert.equal(wordsOf('.pubstats-row', MODEL), `1 ${MODEL} High 91% — 6m 40s — —`);
  await goTo('Daily trends');
  assert.match(wordsOf('.pubstats-frame', MODEL), /^GPT-6.3 Astra No. 1 91% High /);
  assert.equal(placeOf('.pubstats-frame', MODEL), 0);
  await goTo('Value');
  assert.deepEqual(texts('.pubstats-worth-top strong'), ['50×', '28×']);
  const over = new window.Event('pointerover', { bubbles: true });
  await act(async () => all('.pubstats-worth-open')[1].dispatchEvent(over));
  assert.equal(wordsOf('.pubstats-card', 'Plus'), `Last 7 days Plus $20 28× ${amounts}`);
  await goTo('Value over time');
  assert.equal(wordsOf('.pubstats-curve-names li', 'Plus'), 'Plus $20 28×');
  await goTo('Share', 1);
  assert.equal(wordsOf('.pubstats-flow ul > li', 'OpenAI'), 'OpenAI 28.5%');
  assert.equal(wordsOf('.pubstats-flow ol > li', 'Plus'), 'Plus 28.5%');
});

test('what is told of one day alone has its figure in a card like the others, without a curve', async (t) => {
  const known = (count) => Array.from({ length: 7 }, (_, at) => (at < 7 - count ? null : 80));
  const models = [
    ['m-one', 90, 1],
    ['m-two', 80, 2],
  ];
  const value = [
    ['openai', 'plus', 1],
    ['anthropic', 'max', 2],
  ].map(([provider, tier, count]) => ({ provider, tier, usd: 20, worth: 180, factor: 9, course: known(count) }));
  const figures = sharedFigures(7, {
    value,
    speed: { all: models.map(([model, kept]) => ({ model, maker: 'openai', kept })) },
    trend: models.map(([model, , count]) => ({ model, maker: 'openai', kept: known(count) })),
  });
  const { all, texts, click, goTo } = await open(t, { page: 'Daily trends', answers: { 7: { figures } } });
  await choose7Days({ all, click });
  const drawn = (selector) => all('.pubstats-frame').map((one) => Boolean(one.querySelector(selector)));
  assert.deepEqual(drawn('.pubstats-line'), [true, false], 'the ones without a curve come last');
  assert.match(texts('.pubstats-frame')[1], /90%Last 7 days$/);
  await goTo('Value over time');
  assert.deepEqual(
    [drawn('.pubstats-chart').sort(), texts('.pubstats-curve-names b')],
    [
      [false, true],
      ['9×', '9×'],
    ]
  );
});

test('under a period none but its own figures stand, and until they are there the places of the last ones', async (t) => {
  let arrive;
  const answers = { 30: new Promise((resolve) => (arrive = resolve)) };
  const { document, all, texts } = await open(t, { page: 'Performance', loading: true, answers });
  await waitFor(() => !all('[aria-busy="true"]').length);
  const press = (element) =>
    act(async () => element.dispatchEvent(new document.defaultView.MouseEvent('click', { bubbles: true })));
  const choose = async (label, name) => {
    await press(pickNamed(all, label));
    await press(all('[role="option"]').find(({ textContent }) => textContent === name));
  };
  const state = () => [
    ...['Period', 'Agent'].map((label) => pickNamed(all, label).textContent),
    all('.pubstats-body[data-loading]').length,
    all('.pubstats-row').length,
    all('.pubstats-row .pubstats-bone').length > 0,
  ];
  await choose('Agent', 'Lead');
  const [, , , rows] = state();
  assert.ok(rows > 1);
  await choose('Period', 'Last 30 days');
  assert.deepEqual(state(), ['Last 30 days', 'Lead', 1, rows, true]);
  const speed = { lead: [{ model: 'claude-opus-5-6', maker: 'anthropic', effort: 'high', kept: 55 }] };
  await act(async () => arrive({ figures: sharedFigures(30, { speed }) }));
  await waitFor(() => !all('[aria-busy="true"]').length);
  assert.deepEqual([...state(), ...texts('.pubstats-row .pubstats-big')], ['Last 30 days', 'Lead', 0, 1, false, '55%']);
});

test('no choice changes its width or its place, whatever is chosen', async (t) => {
  // Beside the title, and on a line of their own in windows of about 800 and 990 px.
  for (const [width, page, label, names] of [
    [790, 'Extensions', 'Period', ['Last 30 days']],
    [790, 'Performance', 'Agent', ['Lead', 'Worker']],
    [540, 'Performance', 'Agent', ['Lead', 'Worker']],
    [540, 'Daily trends', 'Model', ['Usable models', 'Anthropic']],
    [700, 'Performance', 'Model', ['Usable models', 'Anthropic']],
  ]) {
    await t.test(`${page}, ${label} at ${width} px`, async (t) => {
      const { all, click } = await open(t, { page, width });
      const made = () => all('.pubstats-tools .mx-pick-room').map((one) => one.getAttribute('style'));
      const first = made();
      assert.ok(pickNamed(all, label).closest('[data-words]'), 'its width is made for words');
      for (const name of names) {
        await click(pickNamed(all, label));
        await click(all('[role="option"]').find(({ textContent }) => textContent === name));
        assert.equal(pickNamed(all, label).textContent, name);
        assert.deepEqual(made(), first, name);
      }
    });
  }
});

test('a field of the dashboard opens its page on the same period, of all agents and models', async (t) => {
  const only = { model: 'gemini-4-neon', maker: 'google', effort: 'medium', rank: 1 };
  const own = {
    share: { all: { rows: [{ ...only, share: 0 }] }, lead: { rows: [{ ...only, share: 0.2 }] } },
    speed: { all: [{ ...only, kept: 61, taskMs: 400_000 }] },
  };
  const answers = { 30: { figures: sharedFigures(30, own) } };
  const { all, texts, click, goTo } = await open(t, { page: 'Performance', answers });
  const choose = async (label, name) => {
    await click(pickNamed(all, label));
    await click(all('[role="option"]').find(({ textContent }) => textContent === name));
  };
  await choose('Agent', 'Lead');
  await goTo('Share');
  await choose('Model', 'Anthropic');
  await goTo('Dashboard');
  await choose('Period', 'Last 30 days');
  const press = (name) => click(all('.pubstats-to').find(({ textContent }) => textContent === name));
  const [kept] = texts('.is-fact strong');
  await press('Best kept code');
  assert.deepEqual([kept, texts('.pubstats-row .pubstats-big')], ['61%', ['61%']]);
  await goTo('Dashboard');
  const shared = texts('.is-share b');
  await press('Model share');
  assert.deepEqual([shared, texts('.pubstats-row .pubstats-big')], [['<0.1%'], ['<0.1%']]);
  await goTo('Dashboard');
  await press('Recommended');
  assert.deepEqual(texts('.pubstats-picks .pubstats-big'), ['0.2%']);
  assert.equal(pickNamed(all, 'Period').textContent, 'Last 30 days');
});

/** The model share of the dashboard, and the ways to a day of it. */
async function openShare(t, courses, more) {
  const rows = courses.map((course, at) => ({ model: `m-${at}`, maker: 'x', share: 40 - at, rank: at + 1, course }));
  const answers = { 7: { figures: sharedFigures(7, { share: { all: { rows } } }) } };
  const opened = await open(t, { answers, ...more });
  const { window, all, texts } = opened;
  const [chart] = all('.pubstats-courses');
  const on = (element, kind, name, init) =>
    act(async () => {
      const event = new window[kind](name, { bubbles: true, cancelable: true, ...init });
      const { pointerType } = init;
      if (pointerType)
        Object.defineProperties(event, { pointerType: { value: pointerType }, isPrimary: { value: true } });
      element.dispatchEvent(event);
    });
  return {
    ...opened,
    point: (name, clientX, pointerType = 'mouse') =>
      on(chart, 'MouseEvent', name, { clientX, clientY: 40, pointerType }),
    press: (key) => on(all('.is-share .pubstats-to')[0], 'KeyboardEvent', 'keydown', { key }),
    told: () => [texts('.pubstats-share-day')[0], texts('.is-share li > b').join(' ')],
    inks: () => all('.is-share li').map((one) => one.getAttribute('style').match(/--ink: ?([^;]+)/)[1]),
  };
}

test('the model share tells the last day, or the one that is pointed at or reached by the arrow keys', async (t) => {
  const { point, press, told, inks, texts } = await openShare(t, [
    [10, 20, 30, 40, 50, 60, 70],
    [70, 60, 50, 40, 30, null, 10],
  ]);
  assert.deepEqual(told(), ['Dec 24', '70.0% 10.0%']);
  const own = inks();
  assert.equal(new Set(own).size, 2);
  await point('pointermove', 0);
  assert.deepEqual([told(), inks()], [['Dec 18', '10.0% 70.0%'], own], 'another order changes no colour');
  assert.deepEqual(texts('.is-share [role="status"]'), ['Dec 18: M 0 10.0%, M 1 70.0%']);
  await point('pointerout', 0);
  assert.deepEqual([told(), texts('.is-share [role="status"]')], [['Dec 24', '70.0% 10.0%'], ['']]);
  for (const key of ['ArrowLeft', 'ArrowLeft']) await press(key);
  assert.deepEqual(told(), ['Dec 23', '60.0% <0.1%'], 'a model nobody used on a day has nothing of it');
  for (const key of ['ArrowRight', 'ArrowRight']) await press(key);
  assert.equal(told()[0], 'Dec 24');
});

test('a finger that goes along the model share points at its days, and a tap on it opens the page', async (t) => {
  const course = [10, 20, 30, 40, 50, 60, 70];
  const { point, told, all } = await openShare(t, [course, course.toReversed()], { phone: true, width: 380 });
  await point('pointerdown', 300, 'touch');
  await point('pointermove', 0, 'touch');
  await point('pointerup', 0, 'touch');
  await point('click', 0, 'touch');
  assert.deepEqual([told()[0], all('.pubstats-board').length], ['Dec 18', 1]);
  await point('pointerdown', 300, 'touch');
  await point('pointerup', 300, 'touch');
  await point('click', 300, 'touch');
  assert.equal(all('.pubstats-board').length, 0);
});

test('the model share goes over days without a file, and the names of curves that end together stand apart', async (t) => {
  const gone = [10, 20, null, null, 50, 60, 70];
  const { all } = await openShare(t, [gone, gone, gone, gone, gone, gone]);
  assert.deepEqual(
    ['.is-share li', '.is-share .is-end', '.is-share [stroke-dasharray]'].map((one) => all(one).length),
    [5, 5, 5]
  );
  const tops = all('.is-share li').map(({ style }) => Number.parseFloat(style.top));
  const sorted = tops.toSorted((a, b) => a - b);
  assert.ok(
    sorted.every((top, at) => !at || top - sorted[at - 1] >= 20),
    `names on one another: ${tops}`
  );
});

test('the model share of a file with a single day has bars with the shares of that day, and its date', async (t) => {
  const only = (value) => [null, null, null, null, null, value, null];
  const { all, texts, told, press } = await openShare(t, [only(15), only(30)]);
  await press('ArrowLeft');
  assert.deepEqual([all('.pubstats-courses').length, told()], [0, ['Dec 23', '15.0% 30.0%']]);
  assert.deepEqual(
    all('.is-share li').map(({ style }) => style.getPropertyValue('--h')),
    ['0.5000', '1.0000']
  );
  assert.deepEqual(texts('.is-share .pubstats-tile'), ['M', 'M'], 'a maker without a logo has a letter');
});

test('of a model stand the figures of its recommended effort, or of the one that keeps most, until another is pressed', async (t) => {
  const efforts = ['low', 'medium'].map((effort, at) => ({ effort, kept: 80 + at, limit: 1 + at }));
  const sweet = ['low', null, undefined].map((spot, at) => ({ model: `m-${at}`, maker: 'x', sweet: spot, efforts }));
  const answers = { 7: { figures: sharedFigures(7, { sweet }) } };
  const { all, texts, click } = await open(t, { page: 'Recommended effort', answers });
  const told = () => [
    all('.pubstats-rungs [aria-checked="true"]').map(({ dataset }) => dataset.effort),
    texts('.pubstats-sweet p:first-child > b'),
    texts('.pubstats-costs small'),
  ];
  assert.deepEqual(told(), [['low', 'medium', 'medium'], ['1.0%', '2.0%', '2.0%'], []]);
  assert.equal(all('.pubstats-rungs [data-spot]').length, 1, 'only one that is chosen is marked as such');
  await click(all('.pubstats-rungs')[1].querySelector('[data-effort="low"]'));
  assert.deepEqual(told(), [['low', 'low', 'medium'], ['1.0%', '1.0%', '2.0%'], []]);
  await click(all('.pubstats-rungs')[0].querySelector('[data-effort="medium"]'));
  assert.deepEqual(told(), [['medium', 'low', 'medium'], ['2.0%', '1.0%', '2.0%'], ['+100%']]);
  await click(pickNamed(all, 'Model'));
  await click(all('[role="option"]').find(({ textContent }) => textContent === 'OpenAI'));
  assert.deepEqual(texts('.pubstats-empty'), ['No models'], 'a filter that leaves none');
});

test('a recommended effort without figures stands among the others, and what nobody recommended or pressed is not marked', async (t) => {
  const efforts = ['low', 'medium'].map((effort, at) => ({ effort, kept: 80 + at, limit: 1 }));
  const sweet = ['low', null, undefined, 'max'].map((spot, at) => ({
    ...{ model: `m-${at}`, maker: 'x', sweet: spot, efforts },
  }));
  const { all, texts, click } = await open(t, {
    page: 'Recommended effort',
    answers: { 7: { figures: sharedFigures(7, { sweet }) } },
  });
  const rows = () =>
    all('.pubstats-sweet > section').map((row) => [
      ...['[tabindex="0"]', '[data-spot]', '[data-picked]'].map((one) =>
        [...row.querySelectorAll(`[role="radio"]${one}`)].map(({ textContent }) => textContent).join(' ')
      ),
      [...row.querySelectorAll('.pubstats-costs b')].map(({ textContent }) => textContent).join(' '),
    ]);
  const others = [
    ['Low80%', 'Low80%', '', '1.0% — —'],
    ['Medium81%', '', '', '1.0% — —'],
    ['Medium81%', '', '', '1.0% — —'],
  ];
  assert.deepEqual(rows(), [...others, ['Max—', 'Max—', '', '— — —']]);
  await click(all('.pubstats-rungs')[3].querySelector('[data-effort="low"]'));
  assert.deepEqual(rows(), [...others, ['Low80%', 'Max—', 'Low80%', '1.0% — —']]);
  assert.equal(texts('.pubstats-costs small').length, 0, 'nothing is compared with what has no figures');
});

test('days one chooses recommend what the 30-day file says, and have their figures without it', async (t) => {
  const efforts = ['low', 'medium'].map((effort, at) => ({ effort, kept: 80 + at }));
  const row = { model: 'm', maker: 'x', efforts };
  const day = '2026-12-21';
  const answers = {
    [day]: { figures: figuresOfDay(day, { sweet: [{ ...row, sweet: 'medium' }] }) },
    30: { figures: sharedFigures(30, { sweet: [{ ...row, sweet: 'low' }] }) },
  };
  for (const [month, spots] of [
    [answers[30], ['low']],
    [{ unreachable: true }, []],
    [{}, []],
  ])
    await t.test(spots.length ? 'with it' : `without it, ${JSON.stringify(month)}`, async (t) => {
      const given = { ...answers, 30: month };
      const window = await open(t, { page: 'Performance', answers: given });
      const { host, all, goTo } = window;
      await chooseDays(window, day, day);
      assert.ok(!host.asked.some(([, span]) => span === 30), 'no other page needs it');
      await goTo('Recommended effort');
      assert.ok(host.asked.some(([, span]) => span === 30));
      const shown = () =>
        ['.pubstats-rungs [role="radio"]', '.pubstats-rungs [data-spot]'].map((one) =>
          all(one).map(({ dataset }) => dataset.effort)
        );
      assert.deepEqual(shown(), [['low', 'medium'], spots]);
      given[30] = answers[30];
      await goTo('Performance');
      await goTo('Recommended effort');
      assert.deepEqual(shown(), [['low', 'medium'], ['low']], 'it comes to the figures that stand there already');
    });
});

/** From here on minutes go by when `pass` lets them. */
function clockOf(t, { document, window }) {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: Date.now() });
  // What waits by the real clock waits by this one now.
  document.dispatchEvent(new window.Event('visibilitychange'));
  const settle = () =>
    act(async () => {
      for (let turn = 0; turn < 20; turn++) await null;
    });
  const pass = async (count) => {
    await act(async () => t.mock.timers.tick(count * 60_000));
    await settle();
  };
  return { settle, pass };
}

test('a page keeps the figures it was opened with, and the next one or who stays long has the newer ones', async (t) => {
  const keeping = (kept) => ({
    figures: sharedFigures(7, { speed: { all: [{ model: 'm', maker: 'openai', kept }] } }),
  });
  let arrive;
  const answers = { 7: new Promise((resolve) => (arrive = resolve)) };
  const window = await open(t, { page: 'Performance', kept: { 7: keeping(11).figures }, answers });
  const { texts, goTo } = window;
  const { settle, pass } = clockOf(t, window);
  const shown = () => texts('.pubstats-row .pubstats-big').join();
  arrive(keeping(12));
  await settle();
  assert.equal(shown(), '11%', 'nothing changes under the eyes of who has just opened it');
  await goTo('Share');
  await goTo('Performance');
  assert.equal(shown(), '12%');
  await pass(3);
  await goTo('Share');
  await goTo('Performance');
  answers[7] = keeping(13);
  await pass(2);
  assert.equal(shown(), '12%');
  await pass(2);
  assert.equal(shown(), '13%', 'after a while');
});

test('a day the server was out of reach for is told as soon as it answers, and is not asked for again', async (t) => {
  const day = '2026-12-21';
  const old = { figures: sharedFigures(1), unreachable: true, checkedAt: Date.now() };
  const answers = { 1: old, [day]: { unreachable: true } };
  const window = await open(t, { answers });
  await chooseDays(window, day, day);
  const { host, all, texts } = window;
  assert.deepEqual(
    [texts('.pubstats-empty p'), all('.pubstats-lost').length],
    [['Not connected'], 0],
    'it says so once'
  );
  const { pass } = clockOf(t, window);
  const asked = () => host.asked.splice(0).map(([, span]) => span);
  answers[day] = {};
  asked();
  await pass(5);
  assert.deepEqual([asked(), texts('.pubstats-empty')], [[day], ['Collecting data']]);
  await pass(5);
  assert.deepEqual(asked(), []);
});

test('newer figures are taken up in place while the window can be seen, and none is asked for while it is hidden', async (t) => {
  const answers = { 7: { figures: sharedFigures(7) } };
  const { host, all, texts, document, window } = await open(t, { page: 'Performance', answers });
  const scroller = all('.pubstats-scroll')[0];
  const { settle, pass } = clockOf(t, { document, window });
  let state = 'visible';
  Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => state });
  const turn = async (next) => {
    state = next;
    document.dispatchEvent(new window.Event('visibilitychange'));
    await settle();
  };
  const asked = () => host.asked.splice(0).map(([, span]) => span);
  asked();
  await turn('visible');
  assert.deepEqual(asked(), [], 'they were just asked for');
  answers[7] = { figures: sharedFigures(7, { speed: { all: [{ model: 'm', maker: 'openai', kept: 12 }] } }) };
  await pass(5);
  assert.deepEqual([asked(), texts('.pubstats-row .pubstats-big')], [[7], ['12%']]);
  assert.equal(all('.pubstats-scroll')[0], scroller, 'the page stays where it is');
  await turn('hidden');
  // Till three minutes before the day ends (UTC), which is another one from then on.
  const day = 24 * 60;
  const now = (Date.now() / 60_000) % day;
  await pass((2 * day - 3 - now) % day);
  assert.deepEqual(asked(), []);
  const checkedAt = Date.now();
  answers[7] = { ...answers[7], unreachable: true, checkedAt };
  await turn('visible');
  assert.deepEqual([asked(), texts('.pubstats-row .pubstats-big')], [[7], ['12%']], 'what is held stays');
  assert.match(texts('.pubstats-lost').join(), /^Not connected ?as of \d\d:\d\d$/);
  delete answers[7].unreachable;
  await pass(3);
  assert.deepEqual([asked(), texts('.pubstats-lost')], [[7], []]);
});

test('while the figures load every page stands as it will, and none says that there are none', async (t) => {
  const never = new Promise(() => {});
  const { all, click, texts } = await open(t, { loading: true, answers: { 7: never, 30: never } });
  const pages = texts('.pubstats-menu button');
  for (const [at, name] of pages.entries()) {
    await click(all('.pubstats-menu button')[at]);
    assert.deepEqual([all('.pubstats-page').length, texts('.pubstats-empty')], [1, []], name);
  }
});

test('a page the last figures have nothing for waits for its own, and does not say that there are none', async (t) => {
  const answers = {
    7: { figures: sharedFigures(7, { speed: {}, sweet: [], value: [] }) },
    30: new Promise(() => {}),
  };
  const { all, goTo, texts, click } = await open(t, { loading: true, answers });
  await waitFor(() => !all('[aria-busy="true"]').length);
  await click(pickNamed(all, 'Period'));
  await click(all('[role="option"]')[1]);
  for (const name of ['Daily trends', 'Recommended effort', 'Value over time']) {
    await goTo(name);
    assert.deepEqual([all('.pubstats-page').length, texts('.pubstats-empty')], [1, []], name);
  }
});

for (const [what, known, rows] of [
  [
    'beside one that has them',
    [
      { tier: 'max', share: 75 },
      { tier: 'pro', share: 25 },
    ],
    ['Max30.0%', 'Pro10.0%'],
  ],
  ['as all others', [], []],
]) {
  test(`a subscription whose plans have no shares stands with its name and share alone, ${what}`, async (t) => {
    const plans = {
      rows: [
        { provider: 'openai', share: 60, tiers: [] },
        { provider: 'anthropic', share: 40, tiers: known },
      ],
    };
    const answers = { 30: { figures: sharedFigures(30, { plans }) } };
    const { all, texts, document } = await open(t, { page: 'Share', later: 1, answers });
    assert.deepEqual([texts('.pubstats-flow ul > li').length, texts('.pubstats-flow ol > li')], [2, rows]);
    assert.equal(all('.pubstats-flow > svg path').length, 2 + rows.length);
    assert.doesNotMatch(document.querySelector('.pubstats-flow').outerHTML, /NaN|undefined|Infinity/);
    if (rows.length) assert.equal(all('.pubstats-flow ol > li')[0].style.top, '0px');
  });
}

test('figures that do not fit leave every page standing', async (t) => {
  const answers = { 7: { figures: odd(7) }, 30: { figures: odd(30) } };
  const { all, click, document } = await open(t, { answers });
  const pages = all('.pubstats-menu button').length;
  assert.ok(pages >= 10, `${pages} pages`);
  for (let at = 0; at < pages; at++) {
    await click(all('.pubstats-menu button')[at]);
    assert.ok(document.querySelector('.pubstats-page, .pubstats-empty'), `page ${at}`);
    assert.doesNotMatch(document.querySelector('.pubstats-window').innerHTML, /NaN|undefined|Infinity|\[object/);
  }
});
