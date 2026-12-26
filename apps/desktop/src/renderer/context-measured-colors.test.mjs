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

test('a count above the measured total carries the excess alone, and is an estimate then', () => {
  const status = { composition: [row('system', 900, 900), row('skills', 50, 50), row('messages', 300)] };
  const mix = shown(contextMix(status, 10000, 800));
  assert.deepEqual(mix, { system: [450, true], skills: [50, false], messages: [300, true] });
});

const inspected = (parts, measuredTokens) => ({
  inspection: {
    revision: 'parts',
    entries: [],
    categories: parts.map(([key, tokens, tokenSource]) => ({ key, label: key, tokens, tokenSource, count: 1 })),
    estimatedTokens: parts.reduce((sum, [, tokens]) => sum + tokens, 0),
    calibration: measuredTokens && { source: 'provider', measuredTokens },
  },
});
const figures = (mix) => Object.fromEntries(Object.entries(shown(mix)).map(([key, [tokens]]) => [key, tokens]));

test('a total read before its breakdown is taken by the conversation: the same kinds, the standing ones as they were', () => {
  const parts = [
    ['toolResults', 114000],
    ['assistant', 63000],
    ['system', 60000, 'mixed'],
    ['tools', 8000, 'provider'],
    ['skills', 4200, 'provider'],
    ['attachments', 3100],
    ['agents', 1500, 'provider'],
    ['user', 806],
    ['memory', 96, 'provider'],
    ['reasoning', 0],
    ['mcp', 0],
  ];
  const read = 254702;
  for (const used of [264000, 250000]) {
    const mix = contextMix(inspected(parts, read), 500000, used);
    const now = figures(mix);
    assert.deepEqual(Object.keys(now), Object.keys(figures(contextMix(inspected(parts, read), 500000, read))));
    assert.deepEqual([now.system, now.tools, now.skills, now.agents, now.memory], [60000, 8000, 4200, 1500, 96]);
    assert.ok(Math.abs(now.user - 806) < 806 * 0.1, `${now.user}`);
    assert.deepEqual([mix.unattributed, Object.values(now).reduce((sum, tokens) => sum + tokens, 0)], [0, used]);
  }
  // What the core could not attribute of its own reading is said of the next as well.
  assert.equal(contextMix(inspected(parts, read + 5000), 500000, 264000).unattributed, 5000);
  assert.equal(contextMix(inspected(parts), 500000, 264000).unattributed, 264000 - read);
});

test('a kind that holds nothing gets no part of a division, whatever stands below zero beside it', () => {
  const parts = [
    ['toolResults', 150000],
    ['assistant', 80000],
    ['system', 60000],
    ['user', -700],
    ['reasoning', 0],
    ['mcp', 0],
  ];
  const now = figures(contextMix(inspected(parts), 500000, 264000));
  assert.deepEqual(Object.keys(now), ['toolResults', 'assistant', 'system']);
  assert.equal(now.toolResults + now.assistant + now.system, 264000);
});

test('a part that holds something is never pressed into the few tokens the counts leave over', () => {
  const parts = [
    ['system', 3000, 'provider'],
    ['toolResults', 5000, 'tokenizer'],
    ['reasoning', 900],
    ['mcp', 300],
  ];
  const composition = parts.map(([key, tokens, source]) =>
    row(key.replace('toolResults', 'messages'), tokens, source && tokens)
  );
  for (const status of [inspected(parts, 9200), inspected(parts), { composition }]) {
    const { system, reasoning, mcp, toolResults, messages } = shown(contextMix(status, 10000, 8002));
    assert.deepEqual(
      [system, reasoning, mcp],
      [
        [3000, false],
        [900, true],
        [300, true],
      ]
    );
    assert.deepEqual(toolResults ?? messages, [3802, true], 'the largest count carries the excess');
  }
});

test('a small dip below the counts comes off one of them, and every other count stays', () => {
  const parts = [
    ['system', 60000, 'provider'],
    ['tools', 8000, 'provider'],
    ['skills', 4200, 'provider'],
    ['user', 1000],
    ['assistant', 2000],
  ];
  const composition = [
    ...parts.slice(0, 3).map(([key, tokens]) => row(key, tokens, tokens)),
    row('messages', 2000),
    row('reasoning', 1000),
  ];
  for (const status of [inspected(parts, 75200), inspected(parts), { composition }]) {
    const { system, tools, skills, ...rest } = shown(contextMix(status, 500000, 72500));
    assert.deepEqual(
      [system, tools, skills],
      [
        [57300, true],
        [8000, false],
        [4200, false],
      ]
    );
    assert.deepEqual(Object.values(rest).toSorted(), [
      [1000, true],
      [2000, true],
    ]);
    const slight = shown(contextMix(status, 500000, 74900));
    assert.deepEqual(slight.system, [59700, false], 'a change its shown figure does not tell leaves it a count');
  }
});

test('what came after the last reading grows what a turn adds to, never the text or the picture sent before it', () => {
  const at = (assistant, reasoning, toolResults) => [
    ['user', 1980, 'tokenizer'],
    ['attachments', 934],
    ['system', 12000, 'tokenizer'],
    ['tools', 8000],
    ['assistant', assistant, 'tokenizer'],
    ['reasoning', reasoning, 'provider'],
    ['toolResults', toolResults, 'tokenizer_approx'],
  ];
  const sum = (parts) => parts.reduce((total, [, tokens]) => total + tokens, 0);
  const readings = [at(0, 0, 0), at(900, 300, 0), at(1400, 500, 14000), at(3000, 900, 21000), at(9000, 1200, 22000)];
  for (const [index, parts] of readings.slice(0, -1).entries()) {
    const total = sum(readings[index + 1]);
    const mix = contextMix(inspected(parts, sum(parts)), 400000, total);
    const now = shown(mix);
    assert.deepEqual(
      [now.user, now.attachments, now.system, now.tools],
      [
        [1980, false],
        [934, true],
        [12000, false],
        [8000, true],
      ]
    );
    const held = (key) => parts.find((part) => part[0] === key)[1];
    const added = ['assistant', 'reasoning', 'toolResults'].filter((key) => held(key) > 0);
    assert.equal(mix.unattributed, added.length ? 0 : total - sum(parts), 'before a reply no kind is one that grew');
    const size = added.reduce((all, key) => all + held(key), 0);
    for (const key of added) {
      const share = (held(key) * (size + total - sum(parts))) / size;
      assert.ok(Math.abs(now[key][0] - share) < 1, `${key} ${now[key][0]} of ${share}`);
    }
  }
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
