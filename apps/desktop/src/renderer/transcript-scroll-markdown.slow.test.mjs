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

test('a scroll far away meets the long replies parsed ahead, and parses none itself', async (t) => {
  const page = await opened(t, 14, { sections: 2, parsed: 14 });
  await shown(page, 'far', [-20000, -30000, 40000, -30000, 45000, -60000]);

  const unparsed = await opened(t, 40);
  const { heard, after } = await unparsed.evaluate(async () => {
    const { unshownAfter, settle, unshown } = window.fixture;
    const got = await unshownAfter([-300000]);
    await settle();
    return { heard: got.heard, after: unshown() };
  });
  assert.ok(heard[0] > 0, 'a long reply the reader is taken to out of reach waits for the parser');
  assert.equal(after, 0, 'which then shows it');
});

test('a jump onto a long reply not parsed yet shows it in its frame', async (t) => {
  const page = await opened(t, 40);
  for (const [id, seen, place] of [
    ['long-u10', 'Long prompt 10'],
    ['long-u26', 'Long prompt 26'],
    ['long-r20', 'part 20.3,', { top: 'center', find: 'part 20.3,' }],
  ]) {
    const { frames, says } = await page.evaluate((...args) => window.fixture.jumpTo(...args), id, place ?? {});
    const none = frames.map(() => 0);
    assert.deepEqual(frames, none, `to ${id}: px of the view without its text, a frame`);
    assert.ok(says.includes(seen), `the view stands at ${id}`);
  }
});

test('blocks stay mounted by the height of the view, and farther only while the reader scrolls on', async (t) => {
  const page = await opened(t, 10);
  await page.setViewport({ width: 412, height: 640, deviceScaleFactor: 1 });
  const { height, rest, scrolling, back } = await page.evaluate(async () => {
    const { blocks, frame, leaveEnd, scroll, settle, view, wheel } = window.fixture;
    const atRest = async () => {
      const from = performance.now();
      while (performance.now() - from < 2_100) await frame();
      await settle();
      return blocks();
    };
    await leaveEnd(12000);
    const before = await atRest();
    for (let turn = 0; turn < 6; turn += 1) {
      wheel(-1);
      scroll(-120);
      await frame();
    }
    await frame();
    return { height: view().clientHeight, rest: before, scrolling: blocks(), back: await atRest() };
  });
  for (const [name, { mounted, parked }] of Object.entries({ rest, back })) {
    assert.ok(mounted <= height * 1.25, `${name}: ${mounted}px away at most, of a view of ${height}px`);
    assert.ok(parked >= height * 1.25, `${name}: none missing within it: ${parked}px`);
  }
  assert.ok(
    scrolling.parked >= 2000,
    `while the wheel turns every block within 2000px is there: ${scrolling.parked}px`
  );
});

test('long replies stand in every frame while the last one streams', async (t) => {
  const page = await opened(t, 10);
  await page.evaluate(
    async (text) => {
      const { set, settle, state } = window.fixture;
      set({ liveItem: { ...state().liveItem, text } });
      await settle();
    },
    Array.from({ length: LONG }, (_, at) => section(`live.${at}`)).join('\n\n')
  );
  const wheeled = [-1000, ...there(12, 2000), 1000];
  await shown(page, 'through it', wheeled, { wheel: true, ahead: true, piece: true });
  for (const [name, by] of Object.entries({
    away: [-40000],
    back: [40000],
    farther: [-30000, -30000, 60000, -9000, 9000],
  }))
    await shown(page, name, by, { piece: true });
});

/** Of each painted frame (PNG, base64), the tallest stretch in px without anything drawn across the column. */
const tallestGaps = (page, shots) =>
  page.evaluate(async (frames) => {
    const canvas = new OffscreenCanvas(window.innerWidth, window.innerHeight);
    const context = canvas.getContext('2d', { willReadFrequently: true });
    const gaps = [];
    for (const png of frames) {
      const bitmap = await createImageBitmap(await (await fetch(`data:image/png;base64,${png}`)).blob());
      context.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
      const { data, width, height } = context.getImageData(0, 0, canvas.width, canvas.height);
      let gap = 0;
      let tallest = 0;
      for (let y = 0; y < height; y += 1) {
        const first = (y * width + 48) * 4;
        let flat = true;
        for (let at = first; flat && at < first + (width - 108) * 4; at += 4)
          flat = [0, 1, 2].every((part) => Math.abs(data[at + part] - data[first + part]) < 12);
        gap = flat ? gap + 1 : 0;
        tallest = Math.max(tallest, gap);
      }
      gaps.push(tallest);
    }
    return gaps;
  }, shots);

test('a dragged scrollbar paints no frame without its text', async (t) => {
  const page = await opened(t, 10);
  await page.evaluate(() => window.fixture.settle());
  const bar = await page.evaluate(() => {
    const view = window.fixture.view();
    const { right, top } = view.getBoundingClientRect();
    const thumb = Math.max(16, view.clientHeight ** 2 / view.scrollHeight);
    const along = view.scrollTop / (view.scrollHeight - view.clientHeight);
    return { x: right - 4, y: top + along * (view.clientHeight - thumb) + thumb / 2, from: view.scrollTop };
  });
  const cdp = await page.createCDPSession();
  const shots = [];
  cdp.on('Page.screencastFrame', ({ data, sessionId }) => {
    shots.push(data);
    cdp.send('Page.screencastFrameAck', { sessionId }).catch(() => {});
  });
  await page.mouse.move(bar.x, bar.y);
  await page.mouse.down();
  // A hand moves the thumb no sooner than the press was drawn.
  await page.evaluate(() => window.fixture.settle());
  await cdp.send('Page.startScreencast', { format: 'png', everyNthFrame: 1 });
  for (let at = 1; at <= 30; at += 1) await page.mouse.move(bar.x, bar.y - 14 * Math.min(at, 40 - at));
  const top = await page.evaluate(() => window.fixture.settle().then(() => window.fixture.view().scrollTop));
  await cdp.send('Page.stopScreencast');
  await page.mouse.up();
  assert.ok(bar.from - top > 20_000, `the thumb was dragged: ${bar.from} to ${top}`);
  assert.ok(shots.length >= 10, `${shots.length} frames were painted on the way`);
  const gaps = await tallestGaps(page, shots);
  assert.deepEqual(
    gaps.filter((gap) => gap > 120),
    [],
    `px without text in ${gaps.length} painted frames: ${gaps.join(' ')}`
  );
  assert.equal(await page.evaluate(() => window.fixture.view().hasAttribute('data-bar-held')), false, 'let go');
});
