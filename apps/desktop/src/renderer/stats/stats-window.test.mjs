import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { publishAutoEffort } from '../auto-effort-store.ts';
import { __resetMobileBackForTest } from '../mobile-back.ts';
import { figuresOfDay, sharedFigures, sharedStatsHost } from '../test-support/shared-stats-fixture.mjs';
import { installTestDom } from '../test-support/test-dom.mjs';
import { waitFor } from '../test-support/wait-for.mjs';
import StatsWindow from './StatsWindow.tsx';

/** Opens the window at the size it has on a desktop, on the page of that name; `later` for the second one called so. */
async function open(t, { page, later = 0, loading = false, phone = false, ...options } = {}) {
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
  size('clientWidth', 790);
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
  // Another model leads on the day itself.
  const ofDay = { ...share, worker: { rows: [{ ...row, model: 'claude-opus-5-6', share: 100 }] } };
  const { all, texts, goTo, click } = await open(t, {
    agents,
    answers: { 1: { figures: sharedFigures(1, { share: ofDay }) }, 7: { figures: sharedFigures(7, { share }) } },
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
