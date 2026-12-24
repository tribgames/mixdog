// Narrowing the composer's usage and context, in Chrome: one attribute on an ancestor takes the parts away, step by step.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import React, { act } from 'react';
import { ContextFaceView, UsageFaceView, UsageGraphPart } from './composer-usage-face.tsx';
import { appStyles } from './test-support/app-styles.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';
import { installTestDom } from './test-support/test-dom.mjs';

const h = React.createElement;
const HOUR = 3_600_000;

const limit = (name, percent) => ({
  id: name,
  key: `claude:${name}`,
  window: {},
  name,
  percent,
  share: `${percent}%`,
  tone: '',
  resetAt: Date.now() + 60 * HOUR,
  resetOverride: null,
  counts: true,
});
const usageOf = (...limits) => ({ subscription: 'claude', provider: 'anthropic-oauth', label: 'Claude', limits });
const FACE = {
  limits: 'all',
  logo: true,
  name: 'letters',
  graph: 'bar',
  amount: 'used',
  reset: 'words',
  order: ['logo', 'name', 'graph', 'amount', 'reset'],
};
const CONTEXT = { graph: 'ring', amount: 'used', tokens: 'of', order: ['graph', 'amount', 'tokens'] };

async function pageWith(t, elements) {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  await act(async () =>
    root.render(
      Object.entries(elements).map(([id, element]) =>
        h('div', { key: id, id, style: { width: 'max-content' } }, element)
      )
    )
  );
  const markup = document.querySelector('#root').innerHTML;
  const styles = [await appStyles(), await readFile(new URL('./composer-usage-face.css', import.meta.url), 'utf8')];
  const page = await freshPage(t);
  await page.setContent(
    `<!doctype html><html data-mixdog-theme="dark"><head><style>${styles.join('\n')}</style></head><body>${markup}</body></html>`
  );
  return page;
}

/** What an element shows at every step from 0 (it fits) to 5: its parts, `|` for a divider, and that its box shrinks. */
const readSteps = (page, id) =>
  page.evaluate((id) => {
    const holder = document.getElementById(id);
    const markup = holder.innerHTML;
    let width = Number.POSITIVE_INFINITY;
    const steps = [0, 1, 2, 3, 4, 5].map((step) => {
      if (step) holder.dataset.composerFold = String(step);
      const shown = [...holder.querySelectorAll('.usage-part, .usage-face-divider')].filter((node) =>
        node.checkVisibility()
      );
      const next = holder.getBoundingClientRect().width;
      if (next > width) throw new Error(`step ${step} is wider: ${width} to ${next}`);
      width = next;
      return shown.map((node) => node.dataset.part ?? '|').join(' ');
    });
    if (holder.innerHTML !== markup) throw new Error('the element was drawn again');
    return steps;
  }, id);

test('each step takes away what the one before left, down to the logo and the share', async (t) => {
  const bare = (parts) => ({ ...FACE, logo: false, name: null, graph: null, amount: null, reset: null, ...parts });
  const page = await pageWith(t, {
    one: h(UsageFaceView, { usage: usageOf(limit('7D', 40)), face: FACE }),
    several: h(UsageFaceView, { usage: usageOf(limit('5H', 12), limit('7D', 72), limit('W', 30)), face: FACE }),
    unnamed: h(UsageFaceView, { usage: usageOf(limit('7D', 40)), face: { ...FACE, logo: false } }),
    drawn: h(UsageFaceView, { usage: usageOf(limit('7D', 40)), face: { ...FACE, amount: null } }),
    timed: h(UsageFaceView, { usage: usageOf(limit('7D', 40)), face: bare({ logo: true, reset: 'words' }) }),
    context: h(ContextFaceView, { percent: 42, used: 84_000, limit: 200_000, face: CONTEXT }),
    counted: h(ContextFaceView, {
      percent: 42,
      used: 84_000,
      limit: 200_000,
      face: { ...CONTEXT, graph: null, amount: null },
    }),
  });
  assert.deepEqual(await readSteps(page, 'one'), [
    'logo name graph amount reset',
    'logo name graph amount',
    'logo graph amount',
    'logo graph amount',
    'logo amount',
    'logo amount',
  ]);
  assert.deepEqual(await readSteps(page, 'several'), [
    'logo name graph amount reset | name graph amount reset | name graph amount reset',
    'logo name graph amount | name graph amount | name graph amount',
    'logo name amount | name amount | name amount',
    'logo name amount | name amount | name amount',
    'logo name amount',
    'logo amount',
  ]);
  assert.deepEqual((await readSteps(page, 'unnamed')).at(-1), 'name amount', 'without a logo the name stays');
  assert.deepEqual((await readSteps(page, 'drawn')).at(-1), 'logo graph', 'without its figure the graph is the share');
  assert.deepEqual((await readSteps(page, 'timed')).at(-1), 'logo reset', 'the logo never stands alone');
  assert.deepEqual(await readSteps(page, 'context'), [
    'graph amount tokens',
    'graph amount',
    'graph amount',
    'graph amount',
    'graph',
    'graph',
  ]);
  assert.deepEqual((await readSteps(page, 'counted')).at(-1), 'tokens');
});

test('each graph keeps its size at any share', async (t) => {
  const sizes = {
    bar: [28, 4],
    thick: [28, 9],
    blocks: [42.5, 9],
    dots: [37, 5],
    steps: [23, 12],
    column: [6, 14],
    ring: [15, 15],
    pie: [15, 15],
    half: [20, 12],
  };
  const shares = [0, 42, 100];
  const page = await pageWith(
    t,
    Object.fromEntries(
      Object.keys(sizes).flatMap((graph) =>
        shares.map((percent) => [`${graph}-${percent}`, h(UsageGraphPart, { graph, percent })])
      )
    )
  );
  for (const [graph, size] of Object.entries(sizes)) {
    for (const percent of shares) {
      const box = await page.$eval(`#${graph}-${percent} > .usage-part`, (node) => {
        const { width, height } = node.getBoundingClientRect();
        return [width, height];
      });
      assert.deepEqual(box, size, `${graph} at ${percent}%`);
    }
  }
});
