import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { PROVIDERS, sharedFigures, sharedStatsHost, valueRows } from '../test-support/shared-stats-fixture.mjs';
import { installTestDom } from '../test-support/test-dom.mjs';
import { waitFor } from '../test-support/wait-for.mjs';
import StatsWindow from './StatsWindow.tsx';

const COUNTS = [1, 2, 3, 6, 8];

/** Opens the window at the size it has on a desktop, on the page of that name; `later` for the second one called so. */
async function open(t, { page, later = 0, loading = false, ...options } = {}) {
  const { root, document, window } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Element', 'CustomEvent'],
    rootId: 'root',
  });
  const size = (name, value) =>
    Object.defineProperty(window.HTMLElement.prototype, name, { configurable: true, get: () => value });
  size('clientWidth', 790);
  size('clientHeight', 694);
  const host = sharedStatsHost(options);
  window.mixdogDesktop = host;
  const opened = [];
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
  return { host, opened, document, window, all, texts, click, goTo, text: () => document.body.textContent };
}
const week = (over) => ({
  answers: { 7: { figures: sharedFigures(7, over) }, 30: { figures: sharedFigures(30, over) } },
});

test('the menu has the pages in the order of the owner', async (t) => {
  const { texts } = await open(t);
  assert.deepEqual(texts('.pubstats-menu h3'), ['Models', 'Subscriptions', 'Add-ons']);
  assert.deepEqual(texts('.pubstats-menu button'), [
    ...['Dashboard', 'Recommended models', 'Share', 'Performance', 'Performance over time', 'Sweet spot'],
    ...['Share', 'Combinations', 'Value', 'Value over time', 'Extensions', 'Connectors'],
  ]);
});

const tile = (all, name) => all(`.pubstats-tilefield.is-${name}`)[0];
const wordsOf = (element, selector) => [...element.querySelectorAll(selector)].map(({ textContent }) => textContent);

test('Dashboard: the best of the leading agents; no tile has a button but its head', async (t) => {
  const { all, texts } = await open(t);
  assert.deepEqual(texts('.is-picks li'), ['LeadHighClaude Opus 5.6', 'WorkerHighGPT-6.3 Astra']);
  assert.deepEqual(
    all('.pubstats-tilefield').map((field) => [...field.querySelectorAll('button')].map(({ className }) => className)),
    all('.pubstats-tilefield').map(() => ['pubstats-to'])
  );
  assert.equal(all('.pubstats-to svg').length, 0);
});

test('Dashboard: the four figures, each with the leading model that has it', async (t) => {
  const { texts } = await open(t);
  assert.deepEqual(texts('.is-fact'), [
    'Best kept code84%Claude Opus 5.6',
    'Lowest limit per task2.0%Claude Opus 5.6',
    'Fastest6m40sClaude Opus 5.6',
    'Rising+2.4%pGemini 4 Neon',
  ]);
});

test('Dashboard: every tile opens its page, from anywhere on it and from its head', async (t) => {
  const { all, texts, click, goTo, host } = await open(t);
  const pages = [
    ...[['Recommended models'], ['Performance', 'Code kept'], ['Performance', 'Limit per task']],
    ...[['Performance', 'Time per task'], ['Share'], ['Share'], ['Extensions'], ['Connectors'], ['Share'], ['Value']],
  ];
  for (const [at, [page, sorted]] of pages.entries()) {
    for (const part of ['*:last-child', '.pubstats-to']) {
      await click(all('.pubstats-tilefield')[at].querySelector(part));
      assert.equal(texts('.pubstats-menu [aria-current]')[0], page, `tile ${at}`);
      assert.equal(texts('.pubstats-sort[aria-pressed="true"]')[0], sorted, `tile ${at}`);
      await goTo('Dashboard');
    }
  }
  assert.deepEqual(host.calls, []);
});

test('Dashboard without a provider: the models all the same', async (t) => {
  const { all, texts, click, opened } = await open(t, { connected: [] });
  assert.equal(texts('.is-picks li').length, 2);
  await click(tile(all, 'picks'));
  assert.equal(texts('.pubstats-menu [aria-current]')[0], 'Recommended models');
  assert.deepEqual(opened, []);
});

test('Dashboard, some missing: a figure is a line without a name, a tile says so and keeps its place', async (t) => {
  const { speed, share } = sharedFigures();
  const { all, texts } = await open(
    t,
    week({
      speed: { ...speed, lead: speed.lead.map(({ kept, ...row }) => row) },
      share: { ...share, lead: { rows: share.lead.rows.map(({ gain, ...row }) => row) } },
      plans: { rows: [] },
      value: [],
    })
  );
  assert.deepEqual(texts('.is-fact strong'), ['—', '2.0%', '6m40s', '—']);
  assert.equal(all('.pubstats-tilefield').length, 10);
  assert.deepEqual(texts('.pubstats-wait'), ['Collecting data', 'Collecting data']);
  assert.ok(tile(all, 'plans').querySelector('.pubstats-wait') && tile(all, 'value').querySelector('.pubstats-wait'));
});

test('Dashboard before anything is published: every tile in its place', async (t) => {
  const { all, texts, text } = await open(t, { answers: { 7: {} } });
  assert.equal(all('.pubstats-tilefield').length, 10);
  assert.deepEqual(texts('.is-fact strong'), ['—', '—', '—', '—']);
  assert.equal(texts('.pubstats-wait').length, 6);
  assert.doesNotMatch(text(), /NaN|undefined/);
});

test('Dashboard with any number of providers: at most six parts, the rest as one', async (t) => {
  for (const count of COUNTS) {
    await t.test(`${count} providers`, async (each) => {
      const share = 100 / count;
      const rows = PROVIDERS.slice(0, count).map(([provider]) => ({ provider, share, tiers: [] }));
      const { all } = await open(each, week({ plans: { rows }, value: valueRows(count) }));
      const names = wordsOf(tile(all, 'plans'), 'li > span');
      assert.equal(names.length, Math.min(6, count));
      assert.equal(names.at(-1) === 'Other', count > 6);
      const shares = wordsOf(tile(all, 'plans'), 'li > b').map((one) => Number.parseFloat(one));
      assert.ok(Math.abs(shares.reduce((sum, one) => sum + one, 0) - 100) < 0.01);
      assert.equal(tile(all, 'value').querySelectorAll('li').length, Math.min(6, count));
    });
  }
});

test('one period is read once, and another only when it is chosen', async (t) => {
  const { host, goTo } = await open(t, { page: 'Performance' });
  await goTo('Combinations');
  assert.deepEqual(host.asked, [['getSharedStats', 7]]);
  await goTo('Value over time');
  assert.deepEqual(host.asked.at(-1), ['getSharedStats', 30]);
  assert.equal(host.asked.length, 2);
});

test('while it loads every page has its places, and no word or colour of the placeholders', async (t) => {
  const never = new Promise(() => {});
  const { all, click, document } = await open(t, { loading: true, answers: { 7: never, 30: never } });
  assert.equal(all('.pubstats-menu button').length, 12);
  for (const at of all('.pubstats-menu button').keys()) {
    await click(all('.pubstats-menu button')[at]);
    const page = document.querySelector('.pubstats-page, .pubstats-dash');
    assert.ok(page?.closest('[data-loading]'), `page ${at}`);
    assert.ok(page.querySelector('.pubstats-bone'), `page ${at}`);
    assert.doesNotMatch(page.textContent, /NaN|undefined/);
  }
});

test('a period nothing is published for yet is one line', async (t) => {
  const { all, texts } = await open(t, { page: 'Value over time', answers: { 30: {} } });
  assert.equal(texts('.pubstats-empty')[0], 'Collecting data');
  assert.equal(all('.pubstats-empty button').length, 0);
});

test('an unreachable server shows the kept figures, and without any the way to try again', async (t) => {
  const answers = { 30: { unreachable: true } };
  const { all, texts, click, host } = await open(t, { page: 'Value over time', answers });
  assert.equal(texts('.pubstats-empty p')[0], 'Not connected');
  answers[30] = { unreachable: true, figures: sharedFigures(30) };
  await click(all('.pubstats-empty button')[0]);
  assert.equal(host.asked.length, 3);
  assert.equal(all('.pubstats-empty').length, 0);
  assert.equal(all('.pubstats-chart').length, 6);
});

test('a page without any figure is not in the menu until it has one', async (t) => {
  const nothing = { picks: {}, speed: {}, trend: [], sweet: [], value: [], share: {}, extensions: [], connectors: [] };
  for (const part of ['plans', 'mix']) nothing[part] = { rows: [] };
  const { texts } = await open(t, week(nothing));
  assert.deepEqual(texts('.pubstats-menu button'), ['Dashboard']);
  assert.deepEqual(texts('.pubstats-menu h3'), []);
});

test('before the first figures there is the dashboard alone', async (t) => {
  const { texts } = await open(t, { answers: { 7: {} } });
  assert.deepEqual(texts('.pubstats-menu button'), ['Dashboard']);
});

test('without a connection every page says so, and has the way to try again', async (t) => {
  const { all, texts, goTo } = await open(t, { answers: { 7: { unreachable: true }, 30: { unreachable: true } } });
  assert.equal(all('.pubstats-menu button').length, 12);
  for (const page of ['Performance', 'Value over time']) {
    await goTo(page);
    assert.deepEqual(texts('.pubstats-empty'), ['Not connectedTry again']);
  }
});

test('in the first week, without any kept code, only the page that is about it is missing', async (t) => {
  const { speed, trend } = sharedFigures();
  const without = (rows) => rows.map(({ kept, ...row }) => row);
  const early = {
    speed: { all: without(speed.all), lead: without(speed.lead) },
    trend: without(trend),
    sweet: [],
    languages: [],
  };
  const { texts } = await open(t, week(early));
  assert.equal(texts('.pubstats-menu button').length, 11);
  assert.ok(!texts('.pubstats-menu button').includes('Sweet spot'));
});

test('the window says once whose figures these are', async (t) => {
  const { text } = await open(t);
  assert.equal(text().split('Figures of the people taking part').length, 2);
});

test('every name of a figure says on pointing what it means', async (t) => {
  const { all, goTo } = await open(t);
  const bare = (selector) =>
    all(selector).filter((one) => !one.closest('[data-tooltip]') && !one.querySelector('[data-tooltip]'));
  const told = (selector) => {
    assert.ok(all(selector).length, selector);
    assert.deepEqual(
      bare(selector).map(({ textContent }) => textContent),
      []
    );
  };
  told('.pubstats-tilefield h3');
  for (const [page, selector, at] of [
    ['Share', '.pubstats-list-head .pubstats-end'],
    ['Performance', '.pubstats-list-head .pubstats-end'],
    ['Performance over time', '.mx-segments button'],
    ['Sweet spot', '.pubstats-four-names > *'],
    ['Combinations', '.pubstats-list-head .pubstats-end'],
    ['Extensions', '.pubstats-list-head .pubstats-end:not(:empty)'],
    ['Connectors', '.pubstats-list-head .pubstats-end:not(:empty)'],
    ['Value', '.pubstats-title'],
    ['Value over time', '.pubstats-title'],
    ['Share', '.pubstats-title', 1],
  ]) {
    await goTo(page, at);
    told(selector);
  }
});

test('a hundred rows are drawn as one goes down to them', async (t) => {
  const rows = Array.from({ length: 100 }, (_, index) => ({
    ...{ model: `model-${index}`, maker: 'openai', share: 1, rank: index + 1, move: 0, course: [1, 1] },
  }));
  const { all, document, window } = await open(t, { page: 'Share', ...week({ share: { all: { rows } } }) });
  const drawn = all('.pubstats-row').length;
  assert.ok(drawn < 40, `${drawn} rows at once`);
  assert.equal(document.querySelector('.pubstats-list').getAttribute('aria-rowcount'), '101');
  const page = document.querySelector('.pubstats-scroll');
  page.scrollTop = 100 * 51;
  await act(async () => page.dispatchEvent(new window.Event('scroll')));
  assert.equal(all('.pubstats-row').length, 100);
});

test('Recommended models, some missing: an agent without any has no row', async (t) => {
  const { texts } = await open(t, { page: 'Recommended models' });
  assert.deepEqual(texts('.pubstats-picks h3'), ['Lead', 'Worker']);
});

test('Recommended models: one press sets the model for its agent, through what is connected', async (t) => {
  const { host, all, click, opened } = await open(t, { page: 'Recommended models' });
  const button = (label) => all('.pubstats-picks button').find((one) => one.getAttribute('aria-label') === label);
  await click(button('Worker GPT-6.3 Astra Apply'));
  assert.deepEqual(host.calls, [
    ['setAgentRoute', 'worker', { provider: 'openai-oauth', model: 'gpt-6.3-astra', effort: 'high' }],
  ]);
  await click(button('Lead Claude Opus 5.6 Apply'));
  assert.equal(host.calls[1][0], 'setRoute');
  assert.equal(host.calls[1][1].model, 'claude-opus-5-6');
  await click(button('Lead Gemini 4 Neon Connect'));
  assert.deepEqual(opened, ['closed', 'providers']);
});

for (const [connected, usable] of [
  [['anthropic'], ['Claude Opus 5.6']],
  [['openai'], ['GPT-6.3 Astra']],
  [['antigravity'], ['Claude Opus 5.6', 'Gemini 4 Neon']],
  [[], []],
]) {
  test(`Recommended models with ${connected[0] ?? 'nothing'} connected: only what runs can be set`, async (t) => {
    const { all } = await open(t, { page: 'Recommended models', connected });
    const labels = all('.pubstats-picks section:first-child button').map((one) => one.getAttribute('aria-label'));
    assert.deepEqual(
      labels.filter((label) => label.endsWith('Apply')),
      usable.map((name) => `Lead ${name} Apply`)
    );
    assert.equal(labels.filter((label) => label.endsWith('Connect')).length, 3 - usable.length);
  });
}

test('Model share, some missing: a day held back leaves no gap, one day has no trend', async (t) => {
  const [first, ...rest] = sharedFigures().share.all.rows;
  const rows = [{ ...first, course: [null, null, 40, null, 42, 44, 45] }, ...rest];
  const { texts, document } = await open(t, { page: 'Share', ...week({ share: { all: { rows } } }) });
  assert.deepEqual(texts('.pubstats-list-head > *'), ['Rank', 'Model', 'Trend', 'Share']);
  const line = document.querySelector('.pubstats-spark-line').getAttribute('d');
  assert.equal(line.match(/M/g).length, 1);
  assert.doesNotMatch(line, /NaN/);
});

test('Performance without any kept code yet: no column for it, sorted by the next', async (t) => {
  const without = (rows) => rows.map(({ kept, ...row }) => row);
  const { all, lead } = sharedFigures().speed;
  const speed = { all: without(all).reverse(), lead: without(lead) };
  delete speed.all[2].taskLimit;
  const { texts } = await open(t, { page: 'Performance', ...week({ speed, languages: [] }) });
  assert.deepEqual(texts('.pubstats-list-head button'), [
    ...['Limit per task', 'Time per task', 'Tokens per task', 'tok/s', 'TTFT'],
  ]);
  assert.deepEqual(texts('.pubstats-name > b'), ['GPT-6.3 Astra', 'Gemini 4 Neon', 'Claude Opus 5.6']);
  assert.equal(texts('.pubstats-row:last-child .pubstats-big')[0], '—');
  assert.doesNotMatch(texts('.pubstats-body')[0], /NaN|undefined/);
  assert.equal(texts('.pubstats-tools [aria-label="Language"]').length, 0);
});

test('Performance: what none of the models in sight has a figure for is no column', async (t) => {
  const { all, lead } = sharedFigures().speed;
  const speed = { lead, all: all.map(({ ttftMs, ...row }) => (row.maker === 'google' ? { ...row, ttftMs } : row)) };
  const { texts, all: find, click } = await open(t, { page: 'Performance', ...week({ speed }) });
  assert.ok(texts('.pubstats-list-head button').includes('TTFT'));
  await click(find('.pubstats-tools .mx-pick button')[2]);
  await click(find('[role="option"]')[1]);
  assert.ok(!texts('.pubstats-name > b').includes('Gemini 4 Neon'));
  assert.ok(!texts('.pubstats-list-head button').includes('TTFT'));
});

test('Performance: a Lead model opens its figures over time, in front', async (t) => {
  const { all, click, texts } = await open(t, { page: 'Performance' });
  await click(all('.pubstats-row')[1]);
  assert.equal(texts('.pubstats-menu [aria-current]')[0], 'Performance over time');
  assert.match(texts('.pubstats-chart [data-front] button')[0], /^GPT-6.3 Astra/);
});

test('Performance over time, some missing: no choice of what nobody measured, a late model begins late', async (t) => {
  const trend = sharedFigures(30).trend.map((row, index) => ({
    ...row,
    kept: row.kept.map(() => null),
    taskMs: row.taskMs.map((value, day) => (index === 1 && (day < 20 || day === 25) ? null : value)),
  }));
  const { all, texts } = await open(t, { page: 'Performance over time', ...week({ trend }) });
  assert.deepEqual(texts('.pubstats-tools .mx-segments button'), ['Time per task', 'tok/s']);
  const ways = all('.pubstats-way').map((way) => way.getAttribute('d'));
  assert.equal(ways.length, 3);
  for (const way of ways) {
    assert.equal(way.match(/M/g).length, 1);
    assert.doesNotMatch(way, /NaN/);
  }
  const starts = ways.map((way) => Number(/^M([\d.]+)/.exec(way)[1])).sort((a, b) => a - b);
  assert.deepEqual(starts.slice(0, 2), [38, 38]);
  assert.ok(starts[2] > 200);
});

test('Sweet spot: the effort that is worth it stands out; another says what it brings and costs', async (t) => {
  const { all, texts, click } = await open(t, { page: 'Sweet spot' });
  assert.deepEqual(texts('.pubstats-sweet .pubstats-name > b'), ['Claude Opus 5.6', 'Gemini 4 Neon']);
  const [opus] = all('.pubstats-sweet > section');
  assert.equal(opus.querySelector('[data-spot]').dataset.effort, 'medium');
  assert.deepEqual(wordsOf(opus, '.pubstats-four p'), ['84%', '0.50%', '3m', '80k']);
  await click(opus.querySelector('[data-effort="high"]'));
  assert.equal(wordsOf(opus, '.pubstats-name > span')[0], 'High');
  assert.deepEqual(wordsOf(opus, '.pubstats-four p'), ['85%+1.0%p', '1%+100%', '4m 30s+50%', '120k+50%']);
});

test('Sweet spot: the arrows go from effort to effort, and stop at the ends', async (t) => {
  const { all, window, document } = await open(t, { page: 'Sweet spot' });
  const line = all('.pubstats-rungs')[0];
  const press = (key) =>
    act(async () => line.dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })));
  await press('ArrowLeft');
  await press('ArrowLeft');
  assert.equal(document.activeElement.dataset.effort, 'low');
  assert.equal(line.querySelector('[aria-checked="true"]').dataset.effort, 'low');
});

test('Sweet spot, some missing: one effort is no comparison, alike ones have no spot, no limit no choice', async (t) => {
  const [alike, opus] = sharedFigures().sweet;
  const { sweet: _, ...unlimited } = opus;
  const sweet = [
    alike,
    { ...unlimited, efforts: opus.efforts.map(({ limit, ...one }) => one) },
    { ...opus, model: 'gpt-6.3-astra', efforts: opus.efforts.slice(0, 1) },
  ];
  const { all, texts } = await open(t, { page: 'Sweet spot', ...week({ sweet }) });
  assert.deepEqual(texts('.pubstats-sweet .pubstats-name'), ['Claude Opus 5.6High', 'Gemini 4 NeonAbout equal']);
  assert.equal(all('.pubstats-sweet [data-spot]').length, 0);
  assert.equal(wordsOf(all('.pubstats-sweet > section')[0], '.pubstats-four p')[1], '—');
});

test('Plan share holds with any number of providers: it fills the page, and no names meet', async (t) => {
  for (const count of COUNTS) {
    const rows = PROVIDERS.slice(0, count).map(([provider, , tiers], index) => ({
      provider,
      share: index ? 0.4 : 100 - 0.4 * (count - 1),
      tiers: count === 3 && index === 2 ? [] : tiers.map((tier, at) => ({ tier, share: at ? 1 : 99 })),
    }));
    await t.test(`${count} providers`, async (each) => {
      const { all, document } = await open(each, { page: 'Share', later: 1, ...week({ plans: { rows } }) });
      const high = Number.parseFloat(document.querySelector('.pubstats-flow > div').style.height);
      const lines = all('.pubstats-flow ol > li').map(({ style }) =>
        [style.top, style.height].map((one) => Number.parseFloat(one))
      );
      lines.forEach(([top, tall], index) => {
        assert.ok(tall >= 21.9, `${tall} px`);
        const [before, one] = lines[index - 1] ?? [0, 0];
        assert.ok(top >= before + one - 0.2, `${top} within ${before + one}`);
      });
      const [last, tall] = lines.at(-1);
      assert.ok(Math.abs(last + tall - high) < 1);
      const names = all('.pubstats-flow ul > li').map(({ style }) => Number.parseFloat(style.top));
      assert.equal(names.length, count);
      names.forEach((middle, index) => {
        assert.ok(middle - (names[index - 1] ?? -Infinity) >= 27.9);
      });
      const parts = all('.pubstats-flow > div > svg > g > rect').map((part) => Number(part.getAttribute('height')));
      assert.ok(Math.abs(parts.reduce((sum, one) => sum + one, 4 * (count - 1)) - high) < 1);
      assert.doesNotMatch(
        all('.pubstats-flow > div > svg path')
          .map((way) => way.getAttribute('d'))
          .join(),
        /NaN/
      );
    });
  }
});

test('Combinations, some missing: only what is published, and columns for its providers', async (t) => {
  const plans = { rows: sharedFigures().plans.rows.filter(({ provider }) => provider !== 'openai') };
  const mix = { rows: [{ members: ['anthropic'], share: 100, rank: 1 }] };
  const { all, texts } = await open(t, { page: 'Combinations', ...week({ plans, mix }) });
  assert.equal(all('.pubstats-row').length, 1);
  assert.ok(!texts('.pubstats-list-head')[0].includes('OpenAI'));
});

test('Value holds with any number of providers: one column each, as wide as six have it', async (t) => {
  for (const count of COUNTS) {
    await t.test(`${count} providers`, async (each) => {
      const { all, document } = await open(each, { page: 'Value', ...week({ value: valueRows(count) }) });
      assert.equal(all('.pubstats-worth > section').length, count);
      assert.equal(document.querySelector('.pubstats-worth').style.getPropertyValue('--n'), String(Math.min(6, count)));
      const highs = all('.pubstats-column').map(({ style }) => Number(style.getPropertyValue('--h')));
      assert.ok(highs.every((high) => high > 0 && high <= 1));
      assert.equal(highs[0], 1);
    });
  }
});

test('Value, some missing: a provider without a figure has no column', async (t) => {
  const value = valueRows(3).filter(({ provider }) => provider !== 'anthropic');
  const { texts } = await open(t, { page: 'Value', ...week({ value }) });
  assert.deepEqual(texts('.pubstats-worth-name'), ['Antigravity', 'OpenAI']);
});

test('Value: pointing tells factor, week and month; pressing opens the provider over time', async (t) => {
  const value = valueRows(2).map((row) => (row.tier === 'pro' ? { ...row, usd: 20 } : row));
  const { all, window, texts, click } = await open(t, { page: 'Value', ...week({ value }) });
  const door = all('[data-open="anthropic"]')[0];
  await act(async () => door.dispatchEvent(new window.MouseEvent('pointerover', { bubbles: true })));
  assert.equal(texts('.pubstats-card li[data-front]')[0].replace(/\s+/g, ' '), 'Pro $2039×$180a week$780a month');
  await click(all('[data-open="anthropic"][data-tier="max"]')[0]);
  assert.equal(texts('.pubstats-menu [aria-current]')[0], 'Value over time');
  assert.match(texts('[data-provider="anthropic"] [data-front] button')[0], /^Max/);
});

test('Value over time, some missing: a line begins with its first day and no missing day breaks it', async (t) => {
  const value = valueRows(2, 30).map((row, index) => ({
    ...row,
    course: row.course.map((factor, day) => ((index === 1 && day < 12) || day === 20 ? null : factor)),
  }));
  const { all } = await open(t, { page: 'Value over time', ...week({ value }) });
  assert.equal(all('.pubstats-trend > section').length, 2);
  const [first] = all('.pubstats-trend > section');
  const ways = [...first.querySelectorAll('.pubstats-way')].map((way) => way.getAttribute('d'));
  for (const way of ways) assert.equal(way.match(/M/g).length, 1);
  const starts = ways.map((way) => Number(/^M([\d.]+)/.exec(way)[1])).sort((a, b) => a - b);
  assert.equal(starts[0], 38);
  assert.ok(starts[1] > 200);
});

for (const [page, kind, name] of [
  ['Extensions', 'extensions', 'Git & GitHub'],
  ['Connectors', 'connectors', 'Gmail'],
]) {
  test(`${page}, some missing: what is held back has no row`, async (t) => {
    const { texts } = await open(t, { page, ...week({ [kind]: sharedFigures()[kind].slice(0, 1) }) });
    assert.deepEqual(texts('.pubstats-name > b'), [name]);
  });
}

test('Extensions: what is off here is switched on as in Settings', async (t) => {
  const { all, click, host } = await open(t, { page: 'Extensions' });
  const add = all('.pubstats-row button');
  assert.equal(add.length, 1);
  await click(add[0]);
  assert.deepEqual(host.calls, [['setBuiltinToolEnabled', 'media', true]]);
});
