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

const PARTS = 120;
/** The part that holds code of more lines than stand in the page away from its reader. */
const CODED = 60;
const LINES = 160;
const code = Array.from({ length: LINES }, (_, line) => `const line${line} = read(${line});`).join('\n');
/** A reply of hundreds of blocks, of heights no estimate of them tells. */
const vast = (id) => [
  { kind: 'user', id: `${id}-u`, text: 'All of it', at: 10 },
  {
    kind: 'assistant',
    id: `${id}-r`,
    text: Array.from({ length: PARTS }, (_, at) =>
      [
        `### Part ${at}`,
        `What part ${at} does and why it does it. `.repeat(1 + (at % 9)),
        `| name | value |\n| --- | --- |\n${`| row | value ${at} |\n`.repeat(1 + (at % 6))}`,
        ...(at === CODED ? [`\`\`\`ts\n${code}\n\`\`\``] : []),
      ].join('\n\n')
    ).join('\n\n'),
    at: 11,
  },
];
/** As many blocks in a text short enough to be parsed as it is entered. */
const small = (id) => [
  { kind: 'user', id: `${id}-u`, text: 'All of it', at: 10 },
  {
    kind: 'assistant',
    id: `${id}-r`,
    text: Array.from(
      { length: PARTS },
      (_, at) => `### Part ${at}\n\n${['| a |\n|-|\n| b |', '- c\n- d', id][at % 3]}`
    ).join('\n\n'),
    at: 11,
  },
];

for (const width of [1100, 412])
  test(`a reply of hundreds of blocks, ${width}px wide: what each frame shows of it is drawn, and the line read stays`, async (t) => {
    const page = await openedList(t, 12, { launch, worker: true, width });
    const opened = await page.evaluate(
      async (items, last) => {
        const { enter, painted, set, view } = window.fixture;
        set({ dock: 140 });
        const shown = await painted(() => {
          // The dock's bands come while the reply is parsed: a cover may go within the layout pass that takes one in.
          let frames = 0;
          const grow = () => {
            const dock = document.querySelector('.composer-region');
            if (dock) dock.style.height = `${140 + (frames % 2)}px`;
            frames += 1;
            if (frames < 40) requestAnimationFrame(grow);
          };
          grow();
          enter(items);
        });
        const drawn = view().querySelectorAll('.markdown > [data-md-unit]').length;
        return { unshown: shown.unshown, drawn, says: view().textContent.includes(last) };
      },
      vast('vast'),
      `What part ${PARTS - 1} does`
    );
    assert.equal(opened.unshown, 0, 'px of the view without its text, in the worst frame of its opening');
    assert.ok(opened.says, 'the end of the reply is there');
    assert.ok(opened.drawn < PARTS, `${opened.drawn} of ${3 * PARTS} blocks were drawn for it`);
    await shown(page, 'up into what nobody has seen', Array(20).fill(-300));

    // Into boxes alone: a place far off in the reply, and a match a find puts mid-view.
    const jump = (place) =>
      page.evaluate(async (to) => {
        const { openPlace, painted, view } = window.fixture;
        const { unshown, moved } = await painted(() => requestAnimationFrame(() => openPlace('vast-r', to)));
        const port = view().getBoundingClientRect();
        const heading = [...view().querySelectorAll('h3')].find((one) => one.textContent === to.find);
        const off = heading ? heading.getBoundingClientRect().top - port.top - port.height / 2 : null;
        return { unshown, moved, off: off === null ? null : Math.abs(off) < 140 };
      }, place);
    assert.deepEqual(await jump({ top: -9000 }), { unshown: 0, moved: 0, off: null }, 'a place far off');
    assert.deepEqual(await jump({ top: 'center', find: 'Part 100' }), { unshown: 0, moved: 0, off: true }, 'a find');

    // Entered on a match of the search, in a reply parsed and placed within the entry's commit.
    for (const part of [20, 93]) {
      const entered = await page.evaluate(
        async (items, find) => {
          const { enter, openPlace, owed, painted, pane, view } = window.fixture;
          let left = null;
          const { unshown, moved } = await painted(() => {
            enter(items);
            pane.follow.pause();
            pane.onReveal = () => {
              left ??= owed();
            };
            openPlace(items[1].id, { top: 'center', find });
          });
          pane.onReveal = undefined;
          const says = [...view().querySelectorAll('h3')].some((one) => one.textContent === find);
          return { unshown, moved, left, says };
        },
        small(`found${part}`),
        `Part ${part}`
      );
      assert.deepEqual(entered, { unshown: 0, moved: 0, left: false, says: true }, `entered on part ${part}`);
    }

    // As the menu over a selection hears of it (ReplySelectionMenu.tsx), before the reply is there.
    await page.evaluate(() =>
      document.addEventListener('selectionchange', () => {
        window.selectedText ??= getSelection().toString() || undefined;
      })
    );
    const said = await page.evaluate(
      async (items, coded) => {
        const { enter, frame, openPlace, painted, pane, view } = window.fixture;
        await painted(enter, items);
        // Its code was read, and left.
        pane.follow.pause();
        await painted(() => openPlace('other-r', { top: 'center', find: `Part ${coded}` }));
        await painted(() => openPlace('other-r', { top: 'center', find: 'Part 110' }));
        while (view().querySelector('[data-md-lines]')) await frame();
        const reply = [...view().querySelectorAll('.markdown')].at(-1);
        getSelection().setBaseAndExtent(
          reply.firstElementChild,
          0,
          reply.lastElementChild,
          reply.lastElementChild.childNodes.length
        );
        // Told and read in one task, with nothing run in between.
        document.dispatchEvent(new Event('selectionchange'));
        await new Promise((resolve) => setTimeout(resolve, 50));
        const count = (words) => new Set(window.selectedText.match(words)).size;
        return { parts: count(/What part \d+ does/g), lines: count(/line\d+ =/g) };
      },
      vast('other'),
      CODED
    );
    assert.deepEqual(said, { parts: PARTS, lines: LINES }, 'what the text selected holds of the reply');
  });

test('long replies stand in every frame a scroll shows them', async (t) => {
  const page = await opened(t, 10);
  await shown(page, 'into the history', [-1500, -3000, -9000, -9000]);
  await shown(page, 'slow', there(20, 120), { ahead: true });
  // The wheel's first turn meets a view at rest.
  await shown(page, 'by wheel', [-1000, ...there(12, 2000), 1000], { wheel: true, ahead: true });
  await shown(page, 'by pages', there(12, VIEW * 1.2), { ahead: true });
  await shown(page, 'dragged', [-6000, -6000, 6000, 6000, -12000, 12000, -20000, 20000, -40000, 40000]);
});
