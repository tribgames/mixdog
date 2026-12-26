import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { act } from 'react';

import { sharedFigures } from '../../test-support/shared-stats-fixture.mjs';
import { installTestDom } from '../../test-support/test-dom.mjs';

globalThis.STATS_WORDS = JSON.parse(readFileSync(new URL('../../locales/ko.json', import.meta.url), 'utf8'));
const { createStatistics } = await import('./page.tsx');

const tagOf = (figures) => `"${createHash('sha256').update(JSON.stringify(figures)).digest('hex')}"`;

/** The page around, and a server whose files are `files`, by period: figures, or a status. */
async function open(t, page, files = { 1: sharedFigures(1), 7: sharedFigures(7), 30: sharedFigures(30) }) {
  let statistics;
  // Before the document goes, whose own end is registered next.
  t.after(() => act(async () => statistics.hide()));
  const { document, window } = installTestDom(t, {
    html: '<!doctype html><html><body><div id="tools"></div><div id="room"></div></body></html>',
    expose: ['HTMLElement', 'Node', 'Element', 'CustomEvent', 'history'],
  });
  window.matchMedia = () => ({ matches: false, addEventListener: () => {} });
  for (const [name, value] of [
    ['clientWidth', 1200],
    ['clientHeight', 836],
  ]) {
    Object.defineProperty(window.HTMLElement.prototype, name, { configurable: true, get: () => value });
  }
  const asked = [];
  t.mock.method(globalThis, 'fetch', async (path, { headers }) => {
    const file = files[/^\/v1\/public\/(\d+)\.json$/.exec(path)[1]];
    asked.push([path, headers['If-None-Match'] ?? null]);
    if (file instanceof Error) throw file;
    if (typeof file === 'number') return new Response(null, { status: file });
    const ETag = tagOf(file);
    if (headers['If-None-Match'] === ETag) return new Response(null, { status: 304, headers: { ETag } });
    return Response.json({ v: 1, signed: JSON.stringify(file), sig: '' }, { headers: { ETag } });
  });
  const seen = { pages: [], offered: [] };
  statistics = createStatistics({
    room: document.getElementById('room'),
    tools: document.getElementById('tools'),
    narrow: { matches: false, addEventListener: () => {} },
    onPage: (id) => seen.pages.push(id),
    onOffered: (ids) => {
      seen.offered = ids;
    },
    onWanted: () => void statistics.ask(),
  });
  const ask = async () => {
    let answer;
    await act(async () => {
      answer = await statistics.ask();
    });
    return answer;
  };
  const show = async (id) => {
    await act(async () => statistics.show(id));
    await ask();
  };
  const all = (selector) => [...document.querySelectorAll(selector)];
  const texts = (selector) => all(selector).map(({ textContent }) => textContent.trim());
  const click = async (element) => {
    await act(async () => element.dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true })));
    await ask();
  };
  await show(page);
  asked.length = 0;
  return { files, asked, seen, document, window, ask, show, all, texts, click };
}

test('only the file of the page and period in sight is asked for, by its tag, and the same one draws nothing', async (t) => {
  const { asked, ask, show, window, document, click, all } = await open(t, 'share');
  const changes = [];
  const observer = new window.MutationObserver((records) => changes.push(...records));
  observer.observe(document.body, { subtree: true, childList: true, attributes: true, characterData: true });
  assert.equal(await ask(), null);
  observer.disconnect();
  assert.deepEqual(asked, [['/v1/public/7.json', tagOf(sharedFigures(7))]]);
  assert.equal(changes.length, 0);

  asked.length = 0;
  await click(all('#tools .mx-segments [data-value="1"]')[0]);
  await show('valueTrend');
  assert.deepEqual([...new Set(asked.map(([path]) => path))], ['/v1/public/1.json', '/v1/public/30.json']);
});

test('another file keeps the order that was chosen and the place one is at', async (t) => {
  const { files, ask, click, all, texts } = await open(t, 'speed');
  await click(all('.pubstats-sort')[1]);
  const sorted = texts('.pubstats-sort[aria-pressed="true"]');
  const scroller = all('.pubstats-scroll')[0];
  scroller.scrollTop = 40;
  const { speed } = files[7];
  files[7] = { ...files[7], speed: { ...speed, all: speed.all.map((row) => ({ ...row, tokS: 31 })) } };
  await ask();
  assert.ok(texts('.pubstats-row')[0].includes('31'), texts('.pubstats-row')[0]);
  assert.deepEqual(texts('.pubstats-sort[aria-pressed="true"]'), sorted);
  assert.deepEqual([all('.pubstats-scroll')[0] === scroller, scroller.scrollTop], [true, 40]);
});

test('out of reach: what was read stays and its age is told; what never was has the way to try again', async (t) => {
  const { files, ask, show, texts, click, all } = await open(t, 'plans');
  const before = Date.now();
  files[7] = files[30] = new Error('offline');
  const since = await ask();
  assert.ok(since !== null && since <= before);
  assert.equal(all('.pubstats-flow').length, 1);
  await show('valueTrend');
  assert.deepEqual(texts('.pubstats-empty'), ['연결 안 됨다시 시도']);
  files[30] = sharedFigures(30);
  await click(all('.pubstats-empty button')[0]);
  assert.equal(all('.pubstats-empty').length, 0);
});

test('nothing is published yet: the dashboard alone, as in the app', async (t) => {
  const { seen, texts } = await open(t, 'plans', { 1: 404, 7: 404, 30: 404 });
  assert.deepEqual(texts('.pubstats-empty'), ['데이터 모으는 중']);
  assert.deepEqual(seen.offered, ['dashboard', 'plans']);
});

test('before the first report every page says so and stays in the menu; one period with nothing speaks of itself alone', async (t) => {
  const empty = (period) => {
    const lists = { picks: {}, share: {}, speed: {}, languages: [], plans: { rows: [] }, mix: { rows: [] } };
    const rest = { extensions: [], connectors: [], trend: [], sweet: [], value: [], newModels: [] };
    return { v: 1, kind: 'mixdog-stats', period, from: '2026-12-20', to: '2026-12-26', ...lists, ...rest };
  };
  const { files, seen, show, ask, click, all, texts } = await open(t, 'dashboard', {
    1: empty(1),
    7: empty(7),
    30: empty(30),
  });
  assert.equal(seen.offered.length, 12);
  for (const page of ['dashboard', 'speed', 'plans', 'valueTrend']) {
    await show(page);
    assert.deepEqual(texts('.pubstats-empty'), ['데이터 모으는 중'], page);
    assert.equal(all('.pubstats-page').length, 0, page);
  }
  assert.equal(seen.offered.length, 12);

  await show('dashboard');
  files[30] = sharedFigures(30);
  await ask();
  assert.deepEqual(texts('.pubstats-empty'), ['이 기간 데이터 없음']);
  await click(all('#tools .mx-segments [data-value="30"]')[0]);
  assert.equal(all('.pubstats-tilefield').length, 10);
});

test('a tile that opens another page tells the page around', async (t) => {
  const { seen, click, all, texts } = await open(t, 'dashboard');
  await click(all('.pubstats-tilefield.is-value .pubstats-to')[0]);
  assert.deepEqual(seen.pages, ['value']);
  assert.deepEqual(texts('#tools .mx-segments button'), ['7일', '30일']);
});

test('the models can be chosen by their maker, and not by what somebody has connected', async (t) => {
  const { click, all, texts } = await open(t, 'speed');
  await click(all('#tools .mx-pick button, #tools button.mx-pick, #tools [role="combobox"]')[1]);
  const options = texts('[role="option"]');
  assert.equal(options[0], '모든 모델');
  assert.ok(options.length > 1 && !options.includes(STATS_WORDS['Usable models']), options.join());
});
