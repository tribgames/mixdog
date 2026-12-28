import assert from 'node:assert/strict';
import test from 'node:test';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { JSDOM } from 'jsdom';
import { ContextBody } from './ContextBody.tsx';
import { t } from './i18n.ts';
import { statsMoney, statsPercent, statsTokens } from './usage-stats-model.tsx';

const sessionUsage = {
  turns: 42,
  input: 182_000,
  output: 58_300,
  cacheRead: 3_420_000,
  cacheWrite: 241_000,
  costUsd: 2.47,
  costKnownTurns: 42,
  costUnpricedTurns: 0,
  cacheHitRate: 0.89,
  unmeasuredTurns: 0,
};

const footer = (props) => {
  const html = renderToStaticMarkup(
    React.createElement(ContextBody, { status: { sessionId: 'context', contextWindow: 1000 }, snapshot: {}, ...props })
  );
  return new JSDOM(html).window.document.querySelector('.context-session-usage');
};

/** Each figure of the table and its note, by the figure's name. */
const figuresOf = (node) =>
  Object.fromEntries(
    [...node.querySelectorAll('dl > div')].map((cell) => [
      cell.querySelector('dt').textContent,
      [cell.querySelector('dd').textContent, cell.getAttribute('title')],
    ])
  );

test('a session with a call that reported no usage shows the measured figures as floors', () => {
  const node = footer({
    sessionUsage: { ...sessionUsage, unmeasuredTurns: 3, costUnpricedTurns: 3 },
  });
  const note = t(
    'Some usage was not reported by its provider or has no known price; figures marked ≥ are a lower bound.'
  );
  // The hit rate is the measured calls' own rate: plain, with a tooltip saying so.
  assert.deepEqual(figuresOf(node), {
    [t('API value')]: [`≥ ${statsMoney(sessionUsage)}`, note],
    [t('Turns')]: ['42', null],
    [t('Compactions')]: ['0', null],
    [t('Input')]: [`≥ ${statsTokens(182_000)}`, note],
    [t('Output')]: [`≥ ${statsTokens(58_300)}`, note],
    [t('Speed')]: ['—', null],
    [t('Cache read')]: [`≥ ${statsTokens(3_420_000)}`, note],
    [t('Cache write')]: [`≥ ${statsTokens(241_000)}`, note],
    [t('Cache hit rate')]: [statsPercent(0.89), t('The rate covers only the calls whose usage was reported.')],
  });
});

test('a conversation without a cache hit rate shows none, whatever its ledger totals read', () => {
  for (const unmeasuredTurns of [0, 3]) {
    const shown = figuresOf(footer({ sessionUsage: { ...sessionUsage, unmeasuredTurns, cacheHitRate: null } }));
    assert.deepEqual(shown[t('Cache hit rate')], ['—', null]);
  }
  const apart = figuresOf(footer({ sessionUsage: { ...sessionUsage, cacheHitRate: 0.97 } }));
  assert.deepEqual(
    apart[t('Cache hit rate')],
    [statsPercent(0.97), t('The rate is that of the conversation itself: requests that summarize it are left out.')],
    'one the tokens beside it do not tell says whose it is'
  );
});

test('a turn without a known price marks the cost alone as a floor; nothing priced is no cost', () => {
  const note = t(
    'Some usage was not reported by its provider or has no known price; figures marked ≥ are a lower bound.'
  );
  const shown = figuresOf(footer({ sessionUsage: { ...sessionUsage, costUnpricedTurns: 3 } }));
  assert.deepEqual(shown[t('API value')], [`≥ ${statsMoney(sessionUsage)}`, note]);
  assert.deepEqual(shown[t('Cache hit rate')], [statsPercent(0.89), null]);
  assert.deepEqual(shown[t('Input')], [statsTokens(182_000), null]);
  const none = figuresOf(footer({ sessionUsage: { ...sessionUsage, costUsd: 0, costUnpricedTurns: 42 } }));
  assert.deepEqual(none[t('API value')], ['—', null]);
});

test('a lower bound of zero tokens is no figure; an answer that does not say what it measured is a lower bound', () => {
  const note = t(
    'Some usage was not reported by its provider or has no known price; figures marked ≥ are a lower bound.'
  );
  const shown = figuresOf(
    footer({ sessionUsage: { ...sessionUsage, cacheRead: 0, cacheWrite: 0, unmeasuredTurns: 2 } })
  );
  assert.deepEqual(shown[t('Input')], [`≥ ${statsTokens(182_000)}`, note]);
  assert.deepEqual(shown[t('Output')], [`≥ ${statsTokens(58_300)}`, note]);
  assert.deepEqual(shown[t('Cache read')], ['—', null]);
  assert.deepEqual(shown[t('Cache write')], ['—', null]);
  const { unmeasuredTurns: _, ...unsaid } = sessionUsage;
  assert.deepEqual(figuresOf(footer({ sessionUsage: unsaid }))[t('Input')], [`≥ ${statsTokens(182_000)}`, note]);
});
