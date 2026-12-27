// What a reader scrolls to in long replies is there in the frame that shows it, whichever way, however far and however the
// view is moved: prose, code, lists and tables. In Chrome over the app's own styles.
import assert from 'node:assert/strict';
import test from 'node:test';
import puppeteer from 'puppeteer-core';
import { openedList } from './test-support/transcript-list-page.mjs';

const VIEW = 900;

const section = (at) =>
  [
    `## Part ${at}`,
    `What part ${at} does and why it does it, in a paragraph that wraps over some lines of the column. `.repeat(6),
    Array.from({ length: 6 }, (_, item) => `- point ${item} of part ${at}, with \`code\` and **weight**`).join('\n'),
    `\`\`\`ts\n${Array.from({ length: 90 }, (_, line) => `export const value${at}_${line} = read(${line}, 'part ${at}');`).join('\n')}\n\`\`\``,
    `| name | value |\n| --- | --- |\n${Array.from({ length: 14 }, (_, row) => `| row ${row} | value ${at}.${row} |`).join('\n')}`,
  ].join('\n\n');
const conversation = (turns, sections) =>
  Array.from({ length: turns }, (_, turn) => [
    { kind: 'user', id: `long-u${turn}`, text: `Long prompt ${turn}`, at: 10 + turn * 2 },
    {
      kind: 'assistant',
      id: `long-r${turn}`,
      text: Array.from({ length: sections }, (_, at) => section(`${turn}.${at}`)).join('\n\n'),
      at: 11 + turn * 2,
    },
  ]).flat();

const LONG = 8;
/** Of replies that long, this many fit what is kept of parses. */
const KEPT = 7;
/** Headless Chrome hides scrollbars unless told otherwise, and one of them is dragged here. */
const launch = (options) => puppeteer.launch({ ...options, ignoreDefaultArgs: ['--hide-scrollbars'] });
/** A conversation at its end, as many of its replies parsed ahead as are kept. */
async function opened(t, turns, { sections = LONG, parsed = KEPT } = {}) {
  const page = await openedList(t, 12, { launch, items: conversation(turns, sections) });
  await page.evaluate((count) => window.fixture.parsedAhead(count), parsed);
  return page;
}
const there = (count, by) => Array.from({ length: count }, (_, at) => (at < count / 2 ? -by : by));

/** Each scroll of `by` px in the page: all its frame shows is there and nothing under the eye moved; `ahead`: it is
 *  there even where the frame is painted before the page hears of the scroll. */
async function shown(page, name, by, { wheel = false, ahead = false, piece = false } = {}) {
  const { unheard, heard, moved } = await page.evaluate(
    async (steps, turned, grows) => {
      const { piece: grow, settle, unshownAfter } = window.fixture;
      const got = await unshownAfter(steps, { wheel: turned, each: grows ? grow : undefined });
      await settle();
      return got;
    },
    by,
    wheel,
    piece
  );
  const none = by.map(() => 0);
  assert.deepEqual(heard, none, `${name}: px of the view without its text, a frame`);
  if (ahead) assert.deepEqual(unheard, none, `${name}: the same, painted before the page heard of the scroll`);
  assert.deepEqual(moved, none, `${name}: px the line under the eye moved`);
}

test('long replies stand in every frame a scroll shows them', async (t) => {
  const page = await opened(t, 10);
  await shown(page, 'into the history', [-1500, -3000, -9000, -9000]);
  await shown(page, 'slow', there(20, 120), { ahead: true });
  // The wheel's first turn meets a view at rest.
  await shown(page, 'by wheel', [-1000, ...there(12, 2000), 1000], { wheel: true, ahead: true });
  await shown(page, 'by pages', there(12, VIEW * 1.2), { ahead: true });
  await shown(page, 'dragged', [-6000, -6000, 6000, 6000, -12000, 12000, -20000, 20000, -40000, 40000]);
});
