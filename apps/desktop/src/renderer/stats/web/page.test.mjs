import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { act } from 'react';

import { figuresOfDay, sharedFigures } from '../../test-support/shared-stats-fixture.mjs';
import { installTestDom } from '../../test-support/test-dom.mjs';

globalThis.STATS_WORDS = JSON.parse(readFileSync(new URL('../../locales/ko.json', import.meta.url), 'utf8'));
const { createStatistics } = await import('./page.tsx');

const tagOf = (figures) => `"${createHash('sha256').update(JSON.stringify(figures)).digest('hex')}"`;

/** The page around, and a server whose files are `files`, by period or day: figures, or a status. */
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

test('only the file of the page and period in sight is asked for, by its tag, and the same one draws nothing', async (t) => {
  const { asked, ask, show, window, document, click, all } = await open(t, 'share');
  const changes = [];
  const observer = new window.MutationObserver((records) => changes.push(...records));
  observer.observe(document.body, { subtree: true, childList: true, attributes: true, characterData: true });
  assert.equal(await ask(), null);
  observer.disconnect();
  assert.deepEqual(asked, [['/v1/public/1.json', tagOf(sharedFigures(1))]]);
  assert.equal(changes.length, 0);

  await click(all('#tools .mx-pick > button').at(-1));
  asked.length = 0;
  await click(all('[role="option"]').find(({ textContent }) => textContent.trim() === '7일'));
  await show('valueTrend');
  assert.deepEqual([...new Set(asked.map(([path]) => path))], ['/v1/public/7.json', '/v1/public/30.json']);
});

test('a page about one day has the day at the end of the line, and asks for the file of the one chosen', async (t) => {
  const files = { 1: sharedFigures(1), '2026-12-23': figuresOfDay('2026-12-23') };
  const { asked, click, all } = await open(t, 'value', files);
  assert.equal(all('#tools .mx-pick > button').length, 1);
  await click(all('#tools .mx-pick > button')[0]);
  await click(all('[role="option"]')[1]);
  assert.deepEqual([...new Set(asked.map(([path]) => path))], ['/v1/public/1.json', '/v1/public/2026-12-23.json']);
  assert.ok(all('.pubstats-worth section').length);
});

test('a page without figures says they are being gathered, whatever maker was chosen on another one', async (t) => {
  const without = (period) => sharedFigures(period, { sweet: [] });
  const { show, texts, click, all } = await open(t, 'share', { 1: without(1), 30: without(30) });
  await click(all('.pubstats-tools .mx-pick > button')[0]);
  await click(all('[role="option"]').find(({ textContent }) => textContent.trim() === 'Anthropic'));
  assert.ok(texts('.pubstats-row .pubstats-name').every((name) => name.startsWith('Claude')));
  await show('sweet');
  assert.deepEqual(texts('.pubstats-empty'), ['데이터 모으는 중']);
});
