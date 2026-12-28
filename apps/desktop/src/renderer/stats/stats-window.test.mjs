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
    expose: ['HTMLElement', 'Node', 'Element', 'CustomEvent', 'history'],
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

/** Waits until `read` says `wanted`, and fails with what it says instead. */
async function becomes(read, wanted) {
  const tick = () => new Promise((resolve) => setTimeout(resolve, 20));
  for (let turn = 0; turn < 50 && read() !== wanted; turn++) await act(tick);
  assert.equal(read(), wanted);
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
  await becomes(() => pickOf(all, 'Worker')[0], 'In use');
  assert.deepEqual(pickOf(all, 'Lead'), ['Apply', 'Apply', 'Connect']);
  await click(pickButton(all, 'Lead Claude Opus 5.6 Apply'));
  assert.equal(host.calls.length, 2);
  assert.equal(host.calls[1][0], 'setRoute');
  assert.equal(host.calls[1][1].model, 'claude-opus-5-6');
  await becomes(() => pickOf(all, 'Lead')[0], 'In use');
  await click(pickButton(all, 'Lead Gemini 4 Neon Connect'));
  assert.deepEqual(opened, ['closed', 'providers']);
});

test('web search that follows the main model can be set to a model it alone runs, which counts as usable', async (t) => {
  const row = { model: 'sonar-3', maker: 'google', effort: 'high', rank: 1, share: 100 };
  const [known] = modelsOf(['openai']);
  const { host, all, texts, click } = await open(t, {
    page: 'Recommended models',
    searchModels: [{ ...known, id: row.model, model: row.model, display: row.model }],
    answers: { 1: { figures: sharedFigures(1, { share: { 'web-search': { rows: [row] } } }) } },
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
    answers: { 1: { figures: sharedFigures(1, { share }) } },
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
    answers: { 1: { figures: sharedFigures(1, { share }) } },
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
  assert.deepEqual(texts('.pubstats-picks .pubstats-big'), ['100%', '84%', '16%', '60%', '20%', '15%', '100%']);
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
    languages: [...none, { lang: 'constructor', rows: [...none, { ...model, kept: 0 }] }, { lang: 'go' }],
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
    mix: { rows: [...none, { ...zero, share: 40 }, { members: [], ...zero }, { members: ['constructor'], ...zero }] },
    extensions: [...none, { id: 'constructor', on: 0, used: 0, rank: 1 }],
    connectors: { rows: [...none, { id: 'constructor', on: 0, used: 0, rank: 1 }] },
    value: [
      ...[...none, { provider: 'a"b]', tier: 'x', usd: 20, factor: 9 }],
      ...['x', 'y'].map((tier) => ({ provider: 'constructor', tier, usd: 0, factor: 0, course })),
    ],
  });
};

test('a page about one day opens on the newest one with figures, and shows the one that is chosen', async (t) => {
  const without = { ...sharedFigures(1), to: '2026-12-25', share: {}, plans: { rows: [] } };
  const { host, all, texts, click, goTo } = await open(t, {
    page: 'Share',
    later: 1,
    answers: {
      1: { figures: without },
      '2026-12-24': { figures: figuresOfDay('2026-12-24') },
      '2026-12-21': { figures: figuresOfDay('2026-12-21', { plans: { rows: [] } }) },
    },
  });
  const days = () => all('.pubstats-tools button').at(-1);
  assert.equal(days().textContent.trim(), 'Dec 24');
  assert.ok(texts('.pubstats-page').length, 'the day before stands in for one without a report');
  await click(days());
  assert.deepEqual(texts('[role="option"]'), ['Dec 24', 'Dec 23', 'Dec 21']);
  await click(all('[role="option"]')[2]);
  assert.deepEqual(texts('.pubstats-empty'), ['No data on this day']);
  await goTo('Value');
  assert.equal(days().textContent.trim(), 'Dec 21', 'chosen for the other pages of a day as well');
  assert.ok(texts('.pubstats-worth section').length);
  const spans = [1, 7, 30, '2026-12-24', '2026-12-21'];
  assert.ok(
    host.asked.every(([, span]) => spans.includes(span)),
    `${host.asked}`
  );
});

test('under a period or a day none but its own figures stand, and until they are there the places of the last ones', async (t) => {
  const files = {};
  const answers = { 1: { figures: sharedFigures(1) } };
  for (const span of [30, '2026-12-21']) answers[span] = new Promise((resolve) => (files[span] = resolve));
  const { document, all, texts } = await open(t, { page: 'Share', loading: true, answers });
  await waitFor(() => !all('[aria-busy="true"]').length);
  const press = (element) =>
    act(async () => element.dispatchEvent(new document.defaultView.MouseEvent('click', { bubbles: true })));
  const pick = (label) => all('.pubstats-tools button').find((one) => one.getAttribute('aria-label') === label);
  const choose = async (label, name) => {
    await press(pick(label));
    await press(all('[role="option"]').find(({ textContent }) => textContent === name));
  };
  const state = () => [
    all('.pubstats-body[data-loading]').length,
    all('.pubstats-row').length,
    all('.pubstats-row .pubstats-bone').length > 0,
  ];
  await choose('Period', '30 days');
  assert.deepEqual([pick('Period').textContent, ...state()], ['30 days', 1, 3, true]);
  const [row] = sharedFigures(30).share.all.rows;
  await act(async () =>
    files[30]({ figures: sharedFigures(30, { share: { all: { rows: [{ ...row, share: 100 }] } } }) })
  );
  await waitFor(() => !all('[aria-busy="true"]').length);
  assert.deepEqual([...state(), ...texts('.pubstats-row .pubstats-big')], [0, 1, false, '100%']);
  await press(all('.pubstats-menu button').find(({ textContent }) => textContent === 'Performance'));
  await choose('Language', 'C#');
  await choose('Date', 'Dec 21');
  assert.deepEqual([pick('Date').textContent, pick('Language').textContent, ...state()], ['Dec 21', 'C#', 1, 3, true]);
});

test('a choice keeps its width whatever is chosen, of old figures and on a narrow line, too', async (t) => {
  // Beside the title, and on a line of their own in windows of about 800 and 990 px.
  for (const [width, page, label, names] of [
    [790, 'Extensions', 'Period', ['7 days', '30 days']],
    [540, 'Performance', 'Date', ['Dec 23', 'Dec 21']],
    [540, 'Performance', 'Agent', ['Lead', 'Worker']],
    [540, 'Performance over time', 'Model', ['Usable models', 'Anthropic']],
    [700, 'Performance', 'Model', ['Usable models', 'Anthropic']],
  ]) {
    await t.test(`${page}, ${label} at ${width} px`, async (t) => {
      const { all, texts, click } = await open(t, { page, width });
      const pick = () => all('.pubstats-tools button').find((one) => one.getAttribute('aria-label') === label);
      const made = () => all('.pubstats-tools .mx-pick-room').map((one) => one.getAttribute('style'));
      const first = made();
      assert.ok(pick().closest('[data-words]'), 'its width is made for words');
      for (const name of names) {
        await click(pick());
        await click(all('[role="option"]').find(({ textContent }) => textContent === name));
        assert.match(pick().textContent, new RegExp(`^${name}`));
        assert.deepEqual(made(), first, name);
      }
      if (label === 'Period') {
        assert.deepEqual(texts('.pubstats-tools button'), ['30 days · Dec 24']);
        assert.ok(first[0].includes('30 days · '), 'the day is counted with');
      }
    });
  }
});

test('the period keeps its width while its figures load, before the first report of a day and after a past one', async (t) => {
  const to = new Date().toISOString().slice(0, 10);
  for (const [name, today, day, names] of [
    ['before the first report', { to, share: {} }, null, ['30 days', 'Dec 24']],
    ['after a past day', { to, days: [to, '2026-12-21'] }, 'Dec 21', ['30 days', '1 day']],
  ]) {
    await t.test(name, async (t) => {
      let arrive;
      const answers = {
        1: { figures: sharedFigures(1, today) },
        30: new Promise((resolve) => (arrive = resolve)),
        '2026-12-24': { figures: figuresOfDay('2026-12-24') },
        '2026-12-21': { figures: figuresOfDay('2026-12-21') },
      };
      const { document, all } = await open(t, { loading: true, answers });
      const settled = () => waitFor(() => !all('[aria-busy="true"]').length);
      const press = (element) =>
        act(async () => element.dispatchEvent(new document.defaultView.MouseEvent('click', { bubbles: true })));
      const pick = () => all('.pubstats-tools button')[0];
      const choose = async (label) => {
        await press(pick());
        await press(all('[role="option"]').find(({ textContent }) => textContent === label));
      };
      const made = () => all('.pubstats-tools .mx-pick-room').map((one) => one.getAttribute('style'));
      await settled();
      if (day) await choose(day);
      await settled();
      await press(all('.pubstats-menu button').find(({ textContent }) => textContent === 'Share'));
      await settled();
      const first = made();
      for (const label of names) {
        await choose(label);
        assert.deepEqual([pick().textContent, made()], [label, first]);
        await act(async () => arrive({ figures: sharedFigures(30, { to }) }));
        await settled();
        assert.deepEqual([pick().textContent, made()], [label, first]);
      }
    });
  }
});

test('a field of the dashboard opens its page on the same day, of all agents and models', async (t) => {
  const day = '2026-12-21';
  const only = { model: 'gemini-4-neon', maker: 'google', effort: 'medium', rank: 1 };
  const ofDay = {
    share: { all: { rows: [{ ...only, share: 0 }] }, lead: { rows: [{ ...only, share: 0.2 }] } },
    speed: { all: [{ ...only, kept: 61, taskMs: 400_000 }] },
  };
  const { all, texts, click, goTo } = await open(t, {
    page: 'Performance',
    answers: { [day]: { figures: figuresOfDay(day, ofDay) } },
  });
  const pick = (label) => all('.pubstats-tools button').find((one) => one.getAttribute('aria-label') === label);
  const choose = async (label, name) => {
    await click(pick(label));
    await click(all('[role="option"]').find(({ textContent }) => textContent === name));
  };
  await choose('Language', 'C#');
  await goTo('Share');
  assert.equal(pick('Period').textContent, 'Dec 24', 'the newest day that is told, by its date');
  await choose('Period', '30 days');
  await choose('Model', 'Anthropic');
  await goTo('Dashboard');
  await choose('Date', 'Dec 21');
  const press = (name) => click(all('.pubstats-to').find(({ textContent }) => textContent === name));
  const [kept] = texts('.is-fact strong');
  await press('Best kept code');
  assert.deepEqual([kept, texts('.pubstats-row .pubstats-big')], ['61%', ['61%']]);
  await goTo('Dashboard');
  const shared = texts('.is-share b');
  await press('Model share');
  assert.deepEqual([shared, texts('.pubstats-row .pubstats-big')], [['<0.1%'], ['<0.1%']]);
  assert.equal(pick('Period').textContent, 'Dec 21');
  await goTo('Dashboard');
  await press('Recommended');
  assert.deepEqual(texts('.pubstats-picks .pubstats-big'), ['<1%']);
  await choose('Period', 'Dec 24');
  assert.ok(texts('.pubstats-picks .pubstats-big').length > 1, 'the newest day again');
});

test('a day the file of which knows no sweet spot has none yet', async (t) => {
  const { texts } = await open(t, { page: 'Sweet spot' });
  assert.deepEqual(texts('.pubstats-empty'), ['Collecting data']);
});

test('a sweet spot, a tie and none chosen are told apart', async (t) => {
  const efforts = ['low', 'medium'].map((effort, at) => ({ effort, kept: 80 + at }));
  const sweet = ['low', null, undefined].map((chosen, at) => ({
    model: `m-${at}`,
    maker: 'x',
    sweet: chosen,
    efforts,
  }));
  const { texts } = await open(t, { page: 'Sweet spot', answers: { 1: { figures: sharedFigures(1, { sweet }) } } });
  assert.deepEqual(texts('.pubstats-sweet .pubstats-name > :last-child'), ['Low', 'About equal', 'Collecting data']);
});

test('newer figures are taken up in place while the window can be seen, and none is asked for while it is hidden', async (t) => {
  const answers = { 1: { figures: sharedFigures(1) } };
  const { host, all, texts, document, window } = await open(t, { page: 'Performance', answers });
  const scroller = all('.pubstats-scroll')[0];
  const minutes = (count) => count * 60_000;
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: Date.now() });
  let state = 'visible';
  Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => state });
  const settle = () =>
    act(async () => {
      for (let turn = 0; turn < 20; turn++) await null;
    });
  const turn = async (next) => {
    state = next;
    document.dispatchEvent(new window.Event('visibilitychange'));
    await settle();
  };
  const pass = async (count) => {
    t.mock.timers.tick(minutes(count));
    await settle();
  };
  const asked = () => host.asked.splice(0).map(([, span]) => span);
  asked();
  await turn('visible');
  assert.deepEqual(asked(), [], 'they were just asked for');
  answers[1] = { figures: sharedFigures(1, { speed: { all: [{ model: 'm', maker: 'openai', kept: 12 }] } }) };
  await pass(5);
  assert.deepEqual([asked(), texts('.pubstats-row .pubstats-big')], [[1], ['12%']]);
  assert.equal(all('.pubstats-scroll')[0], scroller, 'the page stays where it is');
  await turn('hidden');
  await pass(60);
  assert.deepEqual(asked(), []);
  answers[1] = { unreachable: true };
  await turn('visible');
  assert.deepEqual([asked(), texts('.pubstats-row .pubstats-big')], [[1], ['12%']], 'out of reach, what is held stays');
});

test('while the figures load every page stands as it will, and none says that there are none', async (t) => {
  const never = new Promise(() => {});
  const { all, click, texts } = await open(t, { loading: true, answers: { 1: never, 7: never, 30: never } });
  const pages = texts('.pubstats-menu button');
  for (const [at, name] of pages.entries()) {
    await click(all('.pubstats-menu button')[at]);
    assert.deepEqual([all('.pubstats-page').length, texts('.pubstats-empty')], [1, []], name);
  }
});

test('a page the figures in sight have nothing for waits for its own, and does not say that there are none', async (t) => {
  const never = new Promise(() => {});
  const { all, goTo, texts } = await open(t, { loading: true, answers: { 7: never, 30: never } });
  await waitFor(() => !all('[aria-busy="true"]').length);
  for (const name of ['Performance over time', 'Sweet spot', 'Value over time']) {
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
    const answers = { 1: { figures: sharedFigures(1, { plans }) } };
    const { all, texts, document } = await open(t, { page: 'Share', later: 1, answers });
    assert.deepEqual([texts('.pubstats-flow ul > li').length, texts('.pubstats-flow ol > li')], [2, rows]);
    assert.equal(all('.pubstats-flow linearGradient').length, rows.length);
    assert.doesNotMatch(document.querySelector('.pubstats-flow').outerHTML, /NaN|undefined|Infinity/);
    if (rows.length) assert.equal(all('.pubstats-flow ol > li')[0].style.top, '0px');
  });
}

test('figures that do not fit leave every page standing', async (t) => {
  const answers = { 1: { figures: odd(1) }, 7: { figures: odd(7) }, 30: { figures: odd(30) } };
  const { all, click, document } = await open(t, { answers });
  const pages = all('.pubstats-menu button').length;
  assert.ok(pages >= 10, `${pages} pages`);
  for (let at = 0; at < pages; at++) {
    await click(all('.pubstats-menu button')[at]);
    assert.ok(document.querySelector('.pubstats-page, .pubstats-empty'), `page ${at}`);
    assert.doesNotMatch(document.querySelector('.pubstats-window').innerHTML, /NaN|undefined|Infinity|\[object/);
  }
});
