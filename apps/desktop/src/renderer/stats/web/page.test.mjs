import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { act } from 'react';

import { figuresOfDay, sharedFigures } from '../../test-support/shared-stats-fixture.mjs';
import { installTestDom } from '../../test-support/test-dom.mjs';
import { waitFor } from '../../test-support/wait-for.mjs';

globalThis.STATS_WORDS = JSON.parse(readFileSync(new URL('../../locales/ko.json', import.meta.url), 'utf8'));
const { createStatistics } = await import('./page.tsx');

const tagOf = (figures) => `"${createHash('sha256').update(JSON.stringify(figures)).digest('hex')}"`;

/** The page around, and a server whose files are `files`, by period: figures, or a status. */
async function open(t, page, files = { 7: sharedFigures(7), 30: sharedFigures(30) }) {
  let statistics;
  // Before the document goes, whose own end is registered next.
  t.after(() => act(async () => statistics.hide()));
  const { document, window } = installTestDom(t, {
    html: '<!doctype html><html><body><div id="tools"></div><div id="room"></div></body></html>',
    expose: ['HTMLElement', 'Node', 'Element', 'CustomEvent', 'MutationObserver', 'history'],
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
    const file = files[/^\/v1\/public\/([\d-]+)\.json$/.exec(path)[1]];
    asked.push([path, headers['If-None-Match'] ?? null]);
    if (file instanceof Error) throw file;
    if (typeof file === 'number') return new Response(null, { status: file });
    const ETag = tagOf(file);
    if (headers['If-None-Match'] === ETag) return new Response(null, { status: 304, headers: { ETag } });
    return Response.json({ v: 1, signed: JSON.stringify(file), sig: '' }, { headers: { ETag } });
  });
  const seen = { pages: [] };
  statistics = createStatistics({
    room: document.getElementById('room'),
    tools: document.getElementById('tools'),
    narrow: { matches: false, addEventListener: () => {} },
    onPage: (id) => seen.pages.push(id),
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

test('only the file of the period in sight is asked for, by its tag, and the same one draws nothing', async (t) => {
  const { asked, ask, show, window, document, click, all } = await open(t, 'share');
  const changes = [];
  const observer = new window.MutationObserver((records) => changes.push(...records));
  observer.observe(document.body, { subtree: true, childList: true, attributes: true, characterData: true });
  assert.equal(await ask(), null);
  observer.disconnect();
  assert.deepEqual(asked, [['/v1/public/7.json', tagOf(sharedFigures(7))]]);
  assert.equal(changes.length, 0);

  await click(all('#tools .mx-pick > button').at(-1));
  asked.length = 0;
  await click(all('[role="option"]').find(({ textContent }) => textContent.trim() === '지난 30일'));
  await show('valueTrend');
  assert.deepEqual([...new Set(asked.map(([path]) => path))], ['/v1/public/30.json'], 'on one period');
});

test('of days one chooses the ones that are over are asked for once, one without a report too', async (t) => {
  const speed = { all: [{ model: 'm', maker: 'openai', kept: 40 }] };
  const files = {
    ...{ 7: sharedFigures(7), 1: sharedFigures(1), '2026-12-22': 404 },
    '2026-12-21': figuresOfDay('2026-12-21', { speed }),
    '2026-12-23': figuresOfDay('2026-12-23', { speed: { all: [{ ...speed.all[0], kept: 60 }] } }),
  };
  t.mock.timers.enable({ apis: ['Date'], now: Date.parse('2026-12-25T12:00:00Z') });
  const { asked, ask, click, all, texts } = await open(t, 'speed', files);
  await click(all('#tools [role="combobox"]').at(-1));
  await click(all('[role="option"]').at(-1));
  for (const day of ['2026-12-21', '2026-12-23']) await click(all(`[data-day="${day}"]`)[0]);
  asked.length = 0;
  await click(all('#tools form button').at(-1));
  assert.deepEqual([...new Set(texts('.pubstats-row .pubstats-big'))], ['50%']);
  const days = asked.splice(0).map(([path]) => path.slice('/v1/public/'.length, -'.json'.length));
  assert.deepEqual(days.filter((day) => day !== '1').sort(), ['2026-12-21', '2026-12-22', '2026-12-23']);
  assert.equal(await ask(), null);
  assert.deepEqual(asked, []);
});

test('yesterday without a file is asked for again, until it has figures', async (t) => {
  const files = { 7: sharedFigures(7), 1: sharedFigures(1), '2026-12-23': 404 };
  t.mock.timers.enable({ apis: ['Date'], now: Date.parse('2026-12-24T00:05:00Z') });
  const { asked, ask, click, all, texts } = await open(t, 'speed', files);
  await click(all('#tools [role="combobox"]').at(-1));
  await click(all('[role="option"]').at(-1));
  for (let end = 0; end < 2; end++) await click(all('[data-day="2026-12-23"]')[0]);
  await click(all('#tools form button').at(-1));
  assert.deepEqual([texts('.pubstats-empty').length, texts('.pubstats-row')], [1, []]);
  files['2026-12-23'] = new Error('out of reach');
  assert.equal(await ask(), null, 'nothing stands there that could be old');
  const speed = { all: [{ model: 'm', maker: 'openai', kept: 40 }] };
  files['2026-12-23'] = figuresOfDay('2026-12-23', { speed });
  t.mock.timers.setTime(Date.parse('2026-12-25T10:00:00Z'));
  await ask();
  assert.deepEqual(texts('.pubstats-row .pubstats-big'), ['40%']);
  asked.length = 0;
  await ask();
  assert.deepEqual(asked, []);
});

test('a page without figures says itself that the server is out of reach, and the one around it does not', async (t) => {
  const files = { 7: sharedFigures(7), 1: sharedFigures(1), '2026-12-21': new Error('out of reach') };
  const { ask, click, all, texts } = await open(t, 'speed', files);
  await click(all('#tools [role="combobox"]').at(-1));
  await click(all('[role="option"]').at(-1));
  for (let end = 0; end < 2; end++) await click(all('[data-day="2026-12-21"]')[0]);
  await click(all('#tools form button').at(-1));
  assert.deepEqual([await ask(), texts('.pubstats-empty p')], [null, ['연결 안 됨']]);
  files['2026-12-21'] = figuresOfDay('2026-12-21');
  assert.deepEqual([await ask(), texts('.pubstats-empty p')], [null, []]);
});

test('chosen days have their figures without the file of the recommended efforts, and an old one is told', async (t) => {
  const row = { model: 'm', maker: 'openai', efforts: ['low', 'high'].map((effort) => ({ effort, kept: 40 })) };
  const files = {
    ...{ 7: sharedFigures(7), 30: new Error('out of reach') },
    1: sharedFigures(1),
    '2026-12-23': figuresOfDay('2026-12-23', { sweet: [{ ...row, sweet: 'low' }] }),
  };
  const { ask, click, all, texts } = await open(t, 'sweet', files);
  await click(all('#tools [role="combobox"]').at(-1));
  await click(all('[role="option"]').at(-1));
  for (let end = 0; end < 2; end++) await click(all('[data-day="2026-12-23"]')[0]);
  await click(all('#tools form button').at(-1));
  const shown = () => [all('.pubstats-rungs [role="radio"]').length, all('.pubstats-rungs [data-spot]').length];
  assert.deepEqual([shown(), texts('.pubstats-empty')], [[2, 0], []]);
  assert.equal(await ask(), null);
  files[30] = sharedFigures(30);
  await ask();
  files[30] = new Error('out of reach');
  assert.equal(typeof (await ask()), 'number');
});

test('a page that comes back out of the memory of the browser, or online, looks at once whether there is anything newer', async (t) => {
  const { asked, window, texts, files, show } = await open(t, 'share');
  const [row] = sharedFigures(7).share.all.rows;
  const shown = () => texts('.pubstats-row .pubstats-big')[0];
  for (const [at, event] of ['pageshow', 'online'].entries()) {
    const before = shown();
    files[7] = sharedFigures(7, { share: { all: { rows: [{ ...row, share: 11 + at }] } } });
    await act(async () => window.dispatchEvent(new window.Event(event)));
    await waitFor(() => asked.length);
    assert.deepEqual([asked.length, shown()], [1, before], `${event}: it changes nothing that is being read`);
    await show('speed');
    await show('share');
    assert.equal(shown(), `${11 + at}.0%`);
    asked.length = 0;
  }
});

test('a page without figures says they are being gathered, whatever maker was chosen on another one', async (t) => {
  const without = (period) => sharedFigures(period, { sweet: [] });
  const { show, texts, click, all } = await open(t, 'share', { 7: without(7), 30: without(30) });
  await click(all('.pubstats-tools .mx-pick > button')[0]);
  await click(all('[role="option"]').find(({ textContent }) => textContent.trim() === 'Anthropic'));
  assert.ok(texts('.pubstats-row .pubstats-name').every((name) => name.startsWith('Claude')));
  await show('sweet');
  assert.deepEqual(texts('.pubstats-empty'), ['데이터 모으는 중']);
});
