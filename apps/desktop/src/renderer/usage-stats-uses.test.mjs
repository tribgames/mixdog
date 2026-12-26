import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import { act } from 'react';
import { assertLoadFailure, harness, pickPeriod, restore, snapshot, t } from './usage-stats-surface-fixtures.mjs';
import { OPEN_TASK_SESSION_EVENT } from './agent-task-events.ts';

after(restore);

const figures = (costUsd, more) => ({
  turns: 3,
  input: 100,
  output: 200,
  cacheRead: 600,
  cacheWrite: 100,
  tokens: 1000,
  unmeasuredTurns: 0,
  costUsd,
  costUnpricedTurns: 0,
  share: 0.25,
  cacheHitRate: 0.75,
  outputTokensPerSecond: 40,
  ...more,
});

/** Statistics of a host that says what the cost was for. */
function told(view = 'hour', anchor, dates) {
  const stats = snapshot(view, 1200, anchor, dates);
  stats.uses = [
    figures(1, { part: 'conversation' }),
    figures(0.5, { part: 'agent' }),
    figures(0.5, { part: 'other', cacheHitRate: null }),
  ];
  return stats;
}

/** A host answering pages of `list`, its questions kept in `asked`. */
function host(list, asked, stats = (question) => told(question.view)) {
  return async (_capability, [question]) => {
    asked.push(question);
    if (question.page === undefined) return stats(question);
    return {
      conversations: {
        page: question.page,
        pageCount: Math.ceil(list.length / 5),
        rows: list.slice(question.page * 5, question.page * 5 + 5),
      },
    };
  };
}

const table = () => document.querySelector(`table[aria-label="${t('Conversations')}"]`);
const names = () => [...table().querySelectorAll('tbody tr')].map((row) => row.cells[0].textContent);
const conversation = (n, more) =>
  figures(10 - n, { sessionId: `s${n}`, title: `Talk ${n}`, deleted: false, openable: true, ...more });

test('a host that does not say what its cost was for is not asked, and neither part shows', async (context) => {
  const render = harness(context);
  const asked = [];
  await render({ data: { getUsageStats: snapshot() }, request: host([conversation(1)], asked) });
  assert.deepEqual(asked, []);
  assert.equal(document.querySelectorAll('.stats-mix').length, 1);
  assert.equal(table(), null);
});

test('the cost is split between the conversations, their agents and everything else', async (context) => {
  const render = harness(context);
  await render({ data: { getUsageStats: told() }, request: host([], []) });
  const card = document.querySelectorAll('.stats-mix')[1];
  assert.equal(card.querySelector('header').textContent, `${t('Usage purpose')}${t('Cost')} $2.00`);
  assert.deepEqual(
    [...card.querySelectorAll('.stats-mix-bar i')].map((part) => part.style.width),
    ['50%', '25%', '25%']
  );
  assert.deepEqual(
    [...card.querySelectorAll('li')].map((part) => part.textContent),
    [
      `${t('Conversation')}$1.00${t('Hit rate')} 75.0%`,
      `${t('Agents')}$0.50${t('Hit rate')} 75.0%`,
      `${t('Everything else')}$0.50${t('Hit rate')} —`,
    ]
  );
  assert.equal(card.querySelector('li').title, `${t('Tokens')} 1K · ${t('Requests')} 3`);
  assert.equal(table(), null, 'a period without conversations has no table');
});

test('the conversations of the period on show are read a page at a time by its own clock', async (context) => {
  const render = harness(context);
  const asked = [];
  const list = [1, 2, 3, 4, 5, 6, 7].map((n) => conversation(n));
  const stats = told();
  await render({ data: { getUsageStats: stats }, request: host(list, asked) });
  assert.deepEqual(asked, [{ view: 'hour', page: 0, asOf: stats.generatedAt }]);
  assert.deepEqual(names(), ['Talk 1', 'Talk 2', 'Talk 3', 'Talk 4', 'Talk 5']);
  assert.deepEqual(
    [...table().rows[1].cells].slice(1).map((cell) => cell.textContent),
    ['25%', '3', '40', '200', '200', '600', '75.0%', '1K', '$9.00']
  );
  assert.equal(table().querySelector('[aria-sort="descending"]').textContent, t('Cost'));
  const pager = document.querySelector('.quota-history-pager');
  assert.equal(pager.querySelector('span').textContent, '1 / 2');
  await act(async () => pager.querySelector(`[aria-label="${t('Next')}"]`).click());
  assert.deepEqual(names(), ['Talk 6', 'Talk 7']);

  asked.length = 0;
  await pickPeriod('Last 7 days');
  assert.deepEqual(asked, [{ view: '7d' }, { view: '7d', page: 0, asOf: stats.generatedAt }]);
  assert.equal(names().length, 5, 'another period starts at its first page');
});

test('the pager names the page the host answered when the list has grown shorter', async (context) => {
  const render = harness(context);
  const stats = told();
  const list = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11].map((n) => conversation(n));
  const ask = host(list, []);
  const request = (capability, [question]) => {
    const pages = Math.ceil(list.length / 5);
    return ask(capability, [{ ...question, page: Math.min(question.page, pages - 1) }]);
  };
  await render({ data: { getUsageStats: stats }, request });
  const step = (label) => document.querySelector(`.quota-history-pager [aria-label="${t(label)}"]`);
  const at = () => document.querySelector('.quota-history-pager span').textContent;
  await act(async () => step('Next').click());
  await act(async () => step('Next').click());
  assert.equal(at(), '3 / 3');
  list.length = 7;
  await render({ data: { getUsageStats: { ...stats, generatedAt: stats.generatedAt + 1 } }, request });
  assert.equal(at(), '2 / 2');
  assert.equal(step('Next').disabled, true);
  assert.equal(document.querySelector('.mx-table-card:has(.quota-history-pager)').getAttribute('aria-busy'), null);
  await act(async () => step('Previous').click());
  assert.equal(at(), '1 / 2');
});

test('a press opens a conversation behind the closed dialog; a deleted one keeps its cost under a neutral name', async (context) => {
  const render = harness(context);
  const steps = [];
  const opened = (event) => steps.push(event.detail.sessionId);
  const { CustomEvent } = globalThis;
  globalThis.CustomEvent = window.CustomEvent;
  window.addEventListener(OPEN_TASK_SESSION_EVENT, opened);
  context.after(() => {
    globalThis.CustomEvent = CustomEvent;
    window.removeEventListener(OPEN_TASK_SESSION_EVENT, opened);
  });
  const list = [
    conversation(1),
    conversation(2, { title: '', deleted: true, openable: false }),
    conversation(3, { title: '' }),
    conversation(4, { openable: false }),
  ];
  await render({ data: { getUsageStats: told() }, request: host(list, []), onClose: () => steps.push('closed') });
  assert.deepEqual(names(), ['Talk 1', t('Deleted conversation'), t('Untitled session'), 'Talk 4']);
  const rows = table().tBodies[0].rows;
  assert.equal(rows[1].querySelector('button'), null);
  assert.equal(rows[3].querySelector('button'), null, 'only what the user can open is a press');
  assert.equal(rows[1].cells[9].textContent, '$8.00');
  await act(async () => rows[0].querySelector('button').click());
  assert.deepEqual(steps, ['closed', 's1']);
});

test('a page that cannot be read says so and leaves the statistics', async (context) => {
  const render = harness(context);
  await render({
    data: { getUsageStats: told() },
    request: async () => {
      throw new Error('ledger busy');
    },
  });
  await assertLoadFailure('ledger busy');
  assert.equal(document.querySelectorAll('.stats-mix').length, 2);
  assert.equal(table(), null);
});

test('on a phone each conversation keeps its cost beside it and its other figures, named, under it', async (context) => {
  const render = harness(context);
  window.matchMedia = () => ({ matches: true, addEventListener() {}, removeEventListener() {} });
  await render({ data: { getUsageStats: told() }, request: host([conversation(1)], []) });
  const [name, cost] = table().tBodies[0].rows[0].cells;
  assert.equal(cost.textContent, '$9.00');
  assert.equal(name.querySelector('.mx-table-word').textContent, 'Talk 1');
  assert.equal(
    name.querySelector('.mx-table-sub').textContent,
    `${t('Share')} 25% · ${t('Requests')} 3 · 40 tok/s · ${t('Tokens')} 1K`
  );
});
