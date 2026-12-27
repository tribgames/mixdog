import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import { harness, restore, snapshot, t } from './usage-stats-surface-fixtures.mjs';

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
  assert.equal(card.querySelector('header').textContent, `${t('Usage purpose')}${t('API value')} $2.00`);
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
