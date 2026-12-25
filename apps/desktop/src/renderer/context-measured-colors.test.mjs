import assert from 'node:assert/strict';
import test from 'node:test';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { JSDOM } from 'jsdom';
import { compactTokens, ContextBody, contextMix } from './ContextBody.tsx';
import { t } from './i18n.ts';

function render(measurement, categories) {
  return JSDOM.fragment(
    renderToStaticMarkup(
      React.createElement(ContextBody, {
        status: {
          sessionId: `colors-${measurement.source}`,
          contextWindow: 10000,
          measurement,
          inspection: {
            revision: 'colors',
            entries: [],
            categories,
            estimatedTokens: categories.reduce((sum, row) => sum + row.tokens, 0),
          },
        },
        snapshot: {},
      })
    )
  );
}

const categories = [
  { key: 'system', label: 'System prompt', tokens: 3000, count: 1 },
  { key: 'messages', label: 'Messages', tokens: 1000, count: 1 },
];

test('measured bar keeps its actual total while colors express estimated category shares', () => {
  const dom = render({ source: 'last_api_request', tokens: 2000 }, categories);
  const bar = dom.querySelector('.context-main-bar');
  assert.equal(bar.querySelector('span').style.width, '20%');
  assert.equal(bar.querySelector('[data-context-key="system"]').style.width, '75%');
  assert.equal(bar.querySelector('[data-context-key="messages"]').style.width, '25%');
  assert.equal(bar.title, t('Measured total; category colors show estimated proportions.'));
  assert.equal(dom.querySelector('button[data-context-key="system"] strong').textContent, '1,500');
  assert.equal(dom.querySelector('button[data-context-key="messages"] strong').textContent, '500');
});

test('unknown measurements do not acquire a colored reading from estimates', () => {
  const dom = render({ source: 'pending', tokens: null }, categories);
  const bar = dom.querySelector('.context-main-bar');
  assert.equal(bar.querySelector('span').style.width, '0%');
  assert.equal(bar.querySelectorAll('b').length, 0);
  assert.equal(bar.getAttribute('aria-label'), t('Awaiting measurement'));
});

test('measured totals without a breakdown retain a plain fill rather than invented categories', () => {
  const dom = render({ source: 'last_api_request', tokens: 2000 }, []);
  const bar = dom.querySelector('.context-main-bar');
  assert.equal(bar.querySelector('span').style.width, '20%');
  assert.equal(bar.querySelectorAll('b').length, 0);
  assert.equal(bar.title, t('Last measured input'));
});

test('a bar whose categories are all counted claims no estimate', () => {
  const counted = [
    { ...categories[0], tokenSource: 'provider' },
    { ...categories[1], tokenSource: 'tokenizer' },
  ];
  const dom = render({ source: 'last_api_request', tokens: 4000 }, counted);
  const bar = dom.querySelector('.context-main-bar');
  assert.equal(bar.title, t('Last measured input'));
  assert.equal(bar.querySelector('[data-context-key="system"]').title, 'System prompt · 75%');
  assert.equal(dom.querySelector('button[data-context-key="system"] strong').textContent, '3,000');
});

const row = (key, tokens, countedTokens = 0) => ({ key, tokens, countedTokens });
const shown = (mix) =>
  Object.fromEntries(
    mix.categories.filter((row) => row.tokens > 0).map((row) => [row.key, [row.tokens, row.estimated]])
  );

test('counted categories keep their count and the estimates divide only what is left of the measured total', () => {
  const status = {
    composition: [row('system', 900, 900), row('tools', 500, 300), row('skills', 50, 50), row('messages', 600)],
  };
  assert.deepEqual(shown(contextMix(status, 10000, 2850)), {
    system: [900, false],
    tools: [700, true],
    skills: [50, false],
    messages: [1200, true],
  });
});

test('the conversation is what the counted parts leave of a measured total, a real figure when nothing else is estimated', () => {
  const status = { composition: [row('system', 900, 900), row('skills', 50, 50), row('messages', 600)] };
  assert.deepEqual(shown(contextMix(status, 10000, 4000)), {
    system: [900, false],
    skills: [50, false],
    messages: [3050, false],
  });
  assert.deepEqual(
    shown(contextMix(status, 10000, 4000, false, false)).messages,
    [3050, true],
    'the total is an estimate'
  );
});

test('counts above the measured total describe another request, so every category is an estimate of it', () => {
  const status = { composition: [row('system', 900, 900), row('messages', 300)] };
  const mix = shown(contextMix(status, 10000, 400));
  assert.deepEqual(mix, { system: [300, true], messages: [100, true] });
});

test('a core that states no composition still shows its categories, all as estimates', () => {
  const status = {
    messages: { semantic: { system: { tokens: 100 }, chat: { tokens: 300 } } },
    request: { toolSchemaBreakdown: { code: { tokens: 100 } } },
  };
  assert.deepEqual(shown(contextMix(status, 10000, 1000)), {
    system: [200, true],
    tools: [200, true],
    messages: [600, true],
  });
});

test('a count that rounds to a thousand thousand reads in millions', () => {
  assert.deepEqual([999_499, 999_500, 999_950, 1_000_000].map(compactTokens), ['999k', '1.0m', '1.0m', '1.0m']);
});
