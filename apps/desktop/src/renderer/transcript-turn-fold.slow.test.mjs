import assert from 'node:assert/strict';
import test from 'node:test';
import { openedList } from './test-support/transcript-list-page.mjs';

// A turn whose work folds as it goes on, in Chrome over the app's own styles: what the reader has before him stands still.

const at = 9_100_000;
const say = (id, text, by, streaming) => ({
  kind: 'assistant',
  id,
  text,
  at: at + by,
  ...(streaming ? { streaming } : {}),
});
const read = (id, by, over = true) => ({
  kind: 'tool',
  id,
  name: 'read',
  args: { file_path: `src/${id}.ts` },
  startedAt: at + by,
  ...(over ? { result: 'ok', completedAt: at + by + 900 } : {}),
});
const LONG = 'The first words of the turn, which go on over several lines of the column before any tool runs. '.repeat(
  6
);
const prompt = { kind: 'user', id: 'q', text: 'Do the work', at };
const done = (final) => ({
  kind: 'turndone',
  id: 'd',
  status: 'completed',
  elapsedMs: 720_000,
  toolCount: 3,
  finalAssistantId: final,
  at: at + 720_000,
});

/** Records, frame by frame from before `steps` until the page stands, where the line and the texts named stand. A step is
 *  what the page is told next, or `press`, which presses the line. */
async function watched(page, steps, texts = []) {
  return page.evaluate(
    async ([changes, names]) => {
      const { fixture } = window;
      const topOf = (row) => (row ? Math.round(row.getBoundingClientRect().top * 100) / 100 : null);
      const frames = [];
      const look = () => {
        const line = [...document.querySelectorAll('.turn-work')].at(-1);
        const mark = document.querySelector('.live-activity .live-activity-icon');
        const last = [...document.querySelectorAll('.transcript-virtual-row')].at(-1);
        frames.push({
          line: topOf(line?.closest('.transcript-virtual-row')),
          mark: topOf(mark),
          under:
            document.querySelector('.transcript').getBoundingClientRect().bottom - last.getBoundingClientRect().bottom,
          inside: document.querySelectorAll('.transcript-virtual-row-content[data-inside]').length,
          texts: Object.fromEntries(
            names.map((id) => [id, topOf(fixture.rowOf(`work:${id}`)?.querySelector('.message'))])
          ),
        });
      };
      look();
      let on = true;
      const each = () => {
        if (!on) return;
        look();
        requestAnimationFrame(each);
      };
      requestAnimationFrame(each);
      for (const change of changes) {
        if (change === 'press') [...document.querySelectorAll('.turn-work > button')].at(-1).click();
        else fixture.set(change);
        await new Promise((resolve) => setTimeout(resolve, 60));
      }
      await fixture.settle();
      while (document.querySelector('.transcript-virtual-row[data-disclosure-animating]')) await fixture.frame();
      on = false;
      look();
      return frames;
    },
    [steps, texts]
  );
}

/** Every frame has the place `of` where it was before the change. */
function still(frames, of, what) {
  const places = frames.map(of).filter((place) => place !== null);
  assert.ok(places.length > 3, `${what}: seen`);
  const [from] = places;
  const worst = Math.max(...places.map((place) => Math.abs(place - from)));
  assert.ok(worst < 1, `${what} moved ${worst}px: ${[...new Set(places)].join(', ')}`);
}

async function working(t, style) {
  const page = await openedList(t, 40, { style });
  const base = await page.evaluate(() => window.fixture.state().items.slice(0, -1));
  const turn = (...own) => [...base, prompt, ...own];
  await page.evaluate((items) => window.fixture.set({ items, liveItem: null, bandRest: true }), turn());
  await page.evaluate(() => window.fixture.settle());
  return { page, turn };
}

test('the line opens and shuts in place in the middle of a conversation', async (t) => {
  const { page, turn } = await working(t, 'concise');
  const items = turn(read('t1', 1000), say('a1', LONG, 3000), read('t2', 5000));
  items.push(say('a2', 'The answer.', 7000), done('a2'));
  items.push({ kind: 'user', id: 'q2', text: 'And?', at: at + 800_000 }, say('a3', LONG.repeat(8), 801_000));
  await page.evaluate((next) => window.fixture.set({ items: next, busy: false }), items);
  await page.evaluate(() => window.fixture.settle());
  await page.evaluate(() => {
    const line = [...document.querySelectorAll('.turn-work')].at(-1).getBoundingClientRect().top;
    return window.fixture.leaveEnd(300 - line);
  });
  for (const way of ['opens', 'shuts']) {
    const frames = await watched(page, ['press'], ['a2']);
    still(frames, ({ line }) => line, `the line as it ${way}`);
    assert.ok(new Set(frames.map(({ texts }) => texts.a2)).size > 5, `the work under it ${way}`);
  }
});

test('the line pressed at the end, or a little above it, stands still as its work opens and shuts; the room left under the rows goes as the reader scrolls', async (t) => {
  const { page, turn } = await working(t, 'concise');
  const items = turn(read('t1', 1000), say('a1', LONG, 3000), read('t2', 5000), say('a2', LONG, 7000), done('a2'));
  await page.evaluate((next) => window.fixture.set({ items: next, busy: false }), items);
  await page.evaluate(() => window.fixture.settle());
  const goesOneWay = (frames, what, of) => {
    const places = frames.map(of).filter((place) => place !== null);
    const steps = places.slice(1).map((place, at) => place - places[at]);
    assert.ok(Math.min(...steps) > -0.5 || Math.max(...steps) < 0.5, `${what} goes both ways: ${places.join(', ')}`);
    return places.at(-1) - places[0];
  };
  const press = async (way) => {
    const frames = await watched(page, ['press'], ['a1', 'a2']);
    still(frames, ({ line }) => line, `the line as it ${way}`);
    const moved = goesOneWay(frames, `the answer as it ${way}`, ({ texts }) => texts.a2);
    assert.ok(Math.abs(moved) > 20, `the answer makes room as the work ${way}`);
    return frames.at(-1).under;
  };
  const rest = (await watched(page, []))[0].under;
  const under = () => watched(page, []).then((frames) => frames.at(-1).under);
  await press('opens');
  const closed = await press('shuts');
  assert.ok(Math.abs(closed - rest) <= 1, 'shut where it was opened, the rows end where they did');
  await press('opens again');
  // At the end of the opened work, and then not as far over it as the work goes on.
  const up = (px) => page.evaluate((by) => window.fixture.leaveEnd(by), px);
  for (const above of [0, 60]) {
    await up(-9999);
    await up(above);
    const room = await press(`shuts ${above}px over the end`);
    assert.ok(room > rest + 20, 'the rows end over the foot of the view');
    await press('opens into the room');
  }
  const room = await press('shuts again');
  await up(20);
  assert.ok(Math.abs((await under()) - (room - 20)) <= 1, 'the room goes with what is scrolled of it');
  await up(9999);
  await up(-9999);
  assert.ok(Math.abs((await under()) - rest) <= 1, 'no room is left at the end');
});

const edit = (id, by, added) => ({
  ...read(id, by),
  name: 'edit',
  args: { file_path: `src/${id}.ts`, old_string: 'x', new_string: 'y' },
  uiDiff: `diff --git a/${id} b/${id}\n--- a/${id}\n+++ b/${id}\n@@ -1 +1,${added + 1} @@\n x\n${'+new\n'.repeat(added)}`,
});
/** One that runs has just begun, whenever it is looked at: a line says how long from 5s. */
const command = (id, by, over = true) => ({
  ...read(id, by, over),
  name: 'shell',
  args: { command: `make ${id}` },
  ...(over ? {} : { startedAt: Date.now() + 600_000 }),
});

/** The line over the last turn's work as it is drawn, frame by frame from before `changes` until its words stand. */
async function lineThrough(page, changes) {
  return page.evaluate(async (steps) => {
    const { fixture } = window;
    const line = () => [...document.querySelectorAll('.turn-work > button')].at(-1);
    const clear = (node) => {
      let ink = 1;
      for (let box = node.parentElement; box && box !== line(); box = box.parentElement)
        ink *= Number(getComputedStyle(box).opacity);
      return ink;
    };
    /** How much of the height between `top` and `bottom` the boxes around `node` leave. */
    const seen = (node, { top, bottom }) => {
      let [from, to] = [top, bottom];
      for (let box = node.parentElement; box && box !== line(); box = box.parentElement) {
        if (getComputedStyle(box).overflowY === 'visible') continue;
        const around = box.getBoundingClientRect();
        [from, to] = [Math.max(from, around.top), Math.min(to, around.bottom)];
      }
      return (to - from) / (bottom - top);
    };
    const look = () => {
      const words = document.createTreeWalker(line(), NodeFilter.SHOW_TEXT);
      const drawn = [];
      const range = document.createRange();
      for (let text = words.nextNode(); text; text = words.nextNode()) {
        range.selectNode(text);
        const place = range.getBoundingClientRect();
        const { left, top } = place;
        if (clear(text) > 0 && seen(text, place) > 0.5) drawn.push({ text: text.data, ink: clear(text), left, top });
      }
      return { drawn, arrow: line().querySelector('.tool-chevron').getBoundingClientRect().left };
    };
    const frames = [look()];
    for (const step of steps) {
      fixture.set(step);
      for (let still = 0; still < 60; ) {
        await fixture.frame();
        frames.push(look());
        still = JSON.stringify(frames.at(-1)) === JSON.stringify(frames.at(-2)) ? still + 1 : 0;
      }
    }
    return { frames };
  }, changes);
}
const says = ({ drawn }) => drawn.map(({ text }) => text).join('');

test('the line over the work says what its calls do while they run, and what stands of it keeps its place as more joins', async (t) => {
  const { page, turn } = await working(t, 'concise');
  const held = [read('r1', 1000), edit('e1', 2000, 2), command('c1', 3000, false), command('c2', 3100, false)];
  const words = (count) => `Read 1 file, edited 1 file, ran ${count} commands`;
  const { result, completedAt, startedAt, uiDiff, ...editing } = held[1];
  await page.evaluate(
    (next) => window.fixture.set({ items: next, busy: true }),
    turn(held[0], editing, ...held.slice(2))
  );
  await page.evaluate(() => window.fixture.settle());
  // The turn glides in after the page has its place.
  await lineThrough(page, [{}]);
  assert.equal(await page.evaluate(() => document.querySelectorAll('.turn-work .tool-diff-counts').length), 0);

  const made = await lineThrough(page, [{ items: turn(...held) }]);
  assert.equal(says(made.frames[0]), words(2));
  assert.equal(
    says(made.frames.at(-1)),
    `${words(2)}+2`,
    'the lines changed right after the words once the edit is made, an empty side left out'
  );
  assert.ok(
    made.frames.every((frame) => says(frame).startsWith(words(2))),
    'beside words that stay'
  );
  assert.ok(new Set(made.frames.map(({ arrow }) => Math.round(arrow))).size > 4, 'the arrow goes along');

  const third = await lineThrough(page, [{ items: turn(...held, command('c3', 3200, false)) }]);
  assert.equal(says(third.frames[0]), `${words(2)}+2`);
  assert.deepEqual(
    new Set(third.frames.slice(1).map(says)),
    new Set([`${words(3)}+2`]),
    'the number is another at once'
  );
  const [{ drawn: first, arrow }] = third.frames;
  const stands = (frame) =>
    Math.abs(frame.arrow - arrow) < 0.01 &&
    frame.drawn.every(
      ({ ink, left, top }, index) =>
        ink === 1 && Math.abs(left - first[index].left) < 0.01 && Math.abs(top - first[index].top) < 0.01
    );
  assert.ok(third.frames.every(stands), 'in words that are drawn whole, where they stood');

  const over = [read('r1', 1000), edit('e1', 2000, 2), command('c1', 3000), command('c2', 3100), command('c3', 3200)];
  const answer = say('a1', 'It is done.', 5000);
  const summary = words(3);
  const answering = await lineThrough(page, [{ items: turn(...over), liveItem: { ...answer, streaming: true } }]);
  assert.equal(
    await page.evaluate(() => [...document.querySelectorAll('.turn-work > [role="status"]')].at(-1).textContent),
    `${summary} Lines changed: +2 −0`
  );
  const ended = { ...done('a1'), toolCount: 5 };
  const end = await lineThrough(page, [{ items: turn(...over, answer, ended), liveItem: null, busy: false }]);
  const last = [...answering.frames, ...end.frames];
  assert.deepEqual(
    new Set(last.map(says)),
    new Set([`${summary}+2`]),
    'and nothing of it changes as the answer comes and the turn ends'
  );
  assert.ok(last.every((frame) => Math.abs(frame.arrow - arrow) < 0.5));

  await page.setViewport({ width: 240, height: 700 });
  await page.evaluate(() => window.fixture.settle());
  const narrow = await page.evaluate(() => {
    const line = [...document.querySelectorAll('.turn-work')].at(-1);
    const words = line.querySelector('.tool-title b');
    const total = line.querySelector('.tool-diff-counts');
    const port = document.querySelector('.transcript').getBoundingClientRect();
    return {
      cut: words.scrollWidth > words.clientWidth,
      whole: total.scrollWidth <= total.clientWidth && total.getBoundingClientRect().right <= port.right,
      height: line.getBoundingClientRect().height,
      title: line.querySelector('.tool-title').title,
      name: total.getAttribute('aria-label'),
    };
  });
  assert.deepEqual(narrow, { cut: true, whole: true, height: 24, title: summary, name: 'Lines changed: +2 −0' });
});

test('what the turn does after its words takes the place of what it did before them, and the end tells of all of it', async (t) => {
  const { page, turn } = await working(t, 'concise');
  const made = edit('e1', 3000, 2);
  const words = say('a1', 'It is done.', 5000);
  await page.evaluate((next) => window.fixture.set(next), {
    items: turn(made),
    liveItem: { ...words, streaming: true },
  });
  await page.evaluate(() => window.fixture.settle());
  const on = await lineThrough(page, [{ items: turn(made, words, command('c1', 6000, false)), liveItem: null }]);
  assert.deepEqual([on.frames[0], on.frames.at(-1)].map(says), ['Edited 1 file+2', 'Ran 1 command']);
  const slow = { ...command('c1', 6000, false), startedAt: Date.now() - 8_000 };
  await page.evaluate((items) => window.fixture.set({ items }), turn(made, words, slow));
  const time = await page.waitForSelector('.turn-work .tool-working-elapsed', { timeout: 5_000 });
  assert.match(await time.evaluate((node) => node.textContent), /^\d+s$/, 'one that goes on says how long, until it ends');
  const later = [made, words, command('c1', 6000), edit('e2', 7000, 3)];
  const more = await lineThrough(page, [{ items: turn(...later) }]);
  assert.equal(says(more.frames.at(-1)), 'Ran 1 command, edited 1 file+3');
  assert.ok(
    more.frames.every(({ drawn: [words] }) => words.ink === 1 && words.text.startsWith('Ran 1 command')),
    'what joins it leaves its words as they stand'
  );
  const ended = [say('a2', 'All of it.', 8000), { ...done('a2'), toolCount: 3 }];
  const end = await lineThrough(page, [{ items: turn(...later, ...ended), busy: false }]);
  assert.equal(says(end.frames.at(-1)), 'Edited 2 files, ran 1 command+5');
});
