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
const LINES = Array.from({ length: 100 }, (_, at) => `Line ${at} of the answer.`).join('\n\n');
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
            names.map((id) => [id, topOf(fixture.rowOf('work:' + id)?.querySelector('.message'))])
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
      on = false;
      look();
      return frames;
    },
    [steps, texts]
  );
}

const shownIds = (page) =>
  page.evaluate(() =>
    window.fixture.pane.rows
      .filter((row) => row._tag === 'AssistantPart' || row._tag === 'TurnWork' || row._tag === 'ToolActivity')
      .slice(-6)
      .map((row) => (row._tag === 'TurnWork' ? 'line' : (row.item?.id ?? row.items.map((item) => item.id).join('+'))))
  );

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

test('the line stands where the mark stood, still while words come and go under it, and the end moves the answer 0 px', async (t) => {
  const { page, turn } = await working(t, 'concise');
  const begun = await watched(page, [{ items: turn(read('t1', 1000, false)) }]);
  still(begun, ({ mark }) => mark, 'the mark');
  const first = say('a1', LONG, 3000);
  await watched(page, [
    { items: turn(read('t1', 1000)), liveItem: say('a1', LONG.slice(0, 90), 3000, true) },
    { liveItem: say('a1', LONG, 3000, true) },
  ]);
  const second = read('t2', 5000, false);
  const again = await watched(page, [{ items: turn(read('t1', 1000), first, second), liveItem: null }], ['a1']);
  still(again, ({ line }) => line, 'the line as a tool runs');
  still(again, ({ texts }) => texts.a1, 'the words as a tool runs');
  const settled = turn(read('t1', 1000), first, read('t2', 5000));
  const answer = 'The answer, which is short.';
  const swapped = await watched(page, [
    { items: settled, liveItem: say('a2', 'The answer,', 7000, true) },
    { liveItem: say('a2', answer, 7000, true) },
  ]);
  still(swapped, ({ line }) => line, 'the line as other words come');
  assert.deepEqual((await shownIds(page)).slice(-2), ['line', 'a2']);
  const ended = await watched(
    page,
    [{ items: [...settled, say('a2', answer, 7000), done('a2')], liveItem: null, busy: false }],
    ['a2']
  );
  still(ended, ({ line }) => line, 'the line as the turn ends');
  still(ended, ({ texts }) => texts.a2, 'the answer as the turn ends');
});

test('the line opens and shuts in place, its rows in order, with the focus on it', async (t) => {
  const { page, turn } = await working(t, 'concise');
  const items = turn(say('a1', 'First words.', 500), read('t1', 1000), say('a2', LONG, 3000), read('t2', 5000));
  items.push(say('a3', 'The answer.', 7000), done('a3'));
  await page.evaluate((next) => window.fixture.set({ items: next, busy: false }), items);
  await page.evaluate(() => window.fixture.settle());
  assert.deepEqual((await shownIds(page)).slice(-2), ['line', 'a3']);
  const press = async () => {
    const box = await page.evaluate(() => {
      const button = [...document.querySelectorAll('.turn-work > button')].at(-1).getBoundingClientRect();
      return { x: button.left + 20, y: button.top + button.height / 2 };
    });
    const place = () =>
      page.evaluate(() => [...document.querySelectorAll('.turn-work')].at(-1).getBoundingClientRect().top);
    const before = await place();
    const frames = watched(page, [{}, {}, {}, {}, {}], ['a3']);
    await page.mouse.click(box.x, box.y);
    return { before, frames: await frames, after: await place() };
  };
  const opened = await press();
  still(opened.frames, ({ line }) => line, 'the line at the end as it opens');
  const under = [...new Set(opened.frames.map(({ texts }) => texts.a3))];
  assert.ok(under.length > 5, `the work eases open: ${under.join(', ')}`);
  assert.deepEqual(await shownIds(page), ['line', 'a1', 't1', 'a2', 't2', 'a3']);
  assert.equal(await page.evaluate(() => document.activeElement.closest('.turn-work') !== null), true);
  const rail = await page.evaluate(() =>
    [...document.querySelectorAll('.transcript-virtual-row-content[data-inside]')].map((row) =>
      [row.dataset.inside, row.querySelector(':scope > .turn-work-sign')?.dataset.sign, row.dataset.rail].join(' ')
    )
  );
  assert.deepEqual(
    rail,
    ['head read under', 'on  under', 'head read over', 'on  '],
    'a sign for each stretch, joined between them'
  );
  const shut = await press();
  assert.deepEqual((await shownIds(page)).slice(-2), ['line', 'a3']);
  still(shut.frames, ({ line }) => line, 'the line at the end as it shuts');
  assert.equal(shut.after, opened.before);
  assert.equal(await page.evaluate(() => window.fixture.pane.follow.following), true, 'and the end is followed on');
  assert.equal(await page.evaluate(() => document.activeElement.closest('.turn-work') !== null), true);
});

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

test('the line opens and shuts in place while the answer under it streams', async (t) => {
  const { page, turn } = await working(t, 'concise');
  const items = turn(read('t1', 1000), say('a1', LONG, 3000), read('t2', 5000));
  const pieces = (from) =>
    Array.from({ length: 8 }, (_, nth) => ({ liveItem: say('a2', LONG.repeat(from + nth), 7000, true) }));
  await page.evaluate((next) => window.fixture.set(next), { items, ...pieces(1)[0] });
  await page.evaluate(() => window.fixture.settle());
  still(await watched(page, ['press', ...pieces(2)]), ({ line }) => line, 'the line as it opens');
  assert.equal((await shownIds(page)).at(-3), 'a1', 'the work stands open');
  still(await watched(page, ['press', ...pieces(10)]), ({ line }) => line, 'the line as it shuts');
  assert.deepEqual((await shownIds(page)).slice(-2), ['line', 'a2']);
});

test('a line that stands open shuts in place at the followed end, and then the rows come down to that end', async (t) => {
  const { page, turn } = await working(t, 'concise');
  const items = turn(read('t1', 1000), say('a1', LONG, 3000), read('t2', 5000), { ...done('a1'), status: 'cancelled' });
  await page.evaluate((next) => window.fixture.set({ items: next, busy: false }), items);
  await page.evaluate(() => window.fixture.settle());
  assert.equal((await shownIds(page)).includes('t2'), true, 'a stopped turn stands open');
  const frames = await watched(page, ['press', {}, {}, {}, {}, {}, {}, {}]);
  assert.equal((await shownIds(page)).includes('t2'), false);
  const shut = frames.findIndex(({ inside }) => inside === 0);
  still(frames.slice(0, shut + 1), ({ line }) => line, 'the line as it shuts');
  const places = frames.slice(shut).map(({ line }) => line);
  const steps = places.slice(1).map((place, nth) => place - places[nth]);
  const down = places.at(-1) - places[0];
  assert.ok(down > 60, `the room the work left: ${down}`);
  assert.ok(Math.min(...steps) >= 0 && Math.max(...steps) < down / 2, `the line comes down with no jump: ${steps}`);
  assert.ok(Math.abs(frames.at(-1).under - frames[0].under) < 1, 'the last row stands at the end, as before');
  assert.equal(await page.evaluate(() => window.fixture.pane.follow.following), true);
});

test('words a reader above the end has before him stay, and fold unseen once he is back', async (t) => {
  const { page, turn } = await working(t, 'concise');
  const first = say('a1', LONG.repeat(3), 3000);
  await page.evaluate((items) => window.fixture.set({ items }), turn(read('t1', 1000), first, read('t2', 5000, false)));
  await page.evaluate(() => window.fixture.settle());
  await page.evaluate(() => window.fixture.leaveEnd(120));
  const items = turn(read('t1', 1000), first, read('t2', 5000));
  const away = await watched(
    page,
    [
      { items, liveItem: say('a2', 'The answer comes', 7000, true) },
      { items: [...items, say('a2', 'The answer comes whole.', 7000), done('a2')], liveItem: null, busy: false },
    ],
    ['a1']
  );
  still(away, ({ texts }) => texts.a1, 'the words being read');
  await page.evaluate(() => window.fixture.follow());
  await page.evaluate(() => window.fixture.settle());
  assert.deepEqual((await shownIds(page)).slice(-2), ['line', 'a2']);
});

test('with the answer alone chosen it comes whole under the line, which stays in view, and reads from its beginning', async (t) => {
  const { page, turn } = await working(t, 'answer');
  const items = turn(read('t1', 1000), say('a1', LONG, 3000), read('t2', 5000, false));
  await page.evaluate((next) => window.fixture.set({ items: next }), items);
  await page.evaluate(() => window.fixture.settle());
  assert.equal((await shownIds(page)).at(-1), 'line', 'at work the line stands alone');
  const whole = turn(read('t1', 1000), say('a1', LONG, 3000), read('t2', 5000), say('a2', LINES, 7000), done('a2'));
  await page.evaluate((next) => window.fixture.set({ items: next, busy: false }), whole);
  await page.evaluate(() => window.fixture.settle());
  const { line, answer, port } = await page.evaluate(() => ({
    line: [...document.querySelectorAll('.turn-work')].at(-1).getBoundingClientRect().top,
    answer: window.fixture.rowOf('work:a2').offsetHeight,
    port: document.querySelector('.transcript').getBoundingClientRect().toJSON(),
  }));
  assert.ok(answer > port.height, 'the answer is longer than the view');
  assert.ok(line >= port.top - 1 && line < port.top + 60, `the line stands at the top of the view: ${line}`);
});

test('a conversation opens folded, and the choice applies to it at once', async (t) => {
  const { page, turn } = await working(t, 'full');
  const items = turn(say('a1', 'First words.', 500), read('t1', 1000), say('a2', 'The answer.', 3000), done('a2'));
  await page.evaluate((next) => window.fixture.set({ items: next, busy: false }), items);
  assert.deepEqual((await shownIds(page)).slice(-3), ['a1', 't1', 'a2']);
  const seen = await page.evaluate(() => {
    window.fixture.style('concise');
    return window.fixture.rowOf('work:a1') === null && [...document.querySelectorAll('.turn-work')].length > 0;
  });
  assert.equal(seen, true, 'in the frame of the choice');
  await page.evaluate(() => window.fixture.settle());
  const folded = await page.evaluate(async () => {
    const look = () => [...document.querySelectorAll('.transcript-virtual-row')].map((row) => row.dataset.timelineKey);
    window.fixture.set({ active: false });
    await window.fixture.frame();
    const first = window.fixture.atReveal(look);
    window.fixture.set({ active: true, visit: 2 });
    return first;
  });
  assert.ok(!folded.includes('work:a1') && folded.includes('work:a2'), 'what is shown first is folded');
});

/** What the pointer changes on the last `line` as it comes over its words: read before and once every transition is over. */
async function pointedAt(page, line) {
  const look = () =>
    page.evaluate((selector) => {
      const header = [...document.querySelectorAll(selector)].at(-1);
      const words = [...header.querySelectorAll('b, small, [data-slot="text-shimmer-char"], .live-activity-meta')];
      const arrow = header.querySelector('.tool-chevron');
      const box = (words[0] ?? header).getBoundingClientRect();
      return {
        words: words.map((word) => getComputedStyle(word).color),
        ground: getComputedStyle(header).backgroundColor,
        arrow: arrow && `${getComputedStyle(arrow).color} ${getComputedStyle(arrow).opacity}`,
        at: { x: box.left + box.width / 2, y: box.top + box.height / 2 },
      };
    }, line);
  await page.mouse.move(2, 2);
  await new Promise((resolve) => setTimeout(resolve, 400));
  const { at: place, ...rest } = await look();
  await page.mouse.move(place.x, place.y);
  await new Promise((resolve) => setTimeout(resolve, 400));
  const { at: _at, ...under } = await look();
  assert.ok(rest.words.length > 0, `${line}: seen`);
  assert.deepEqual(under.words, rest.words, `${line}: the words keep their colour`);
  assert.equal(under.ground, rest.ground, `${line}: no ground comes`);
  return under.arrow !== rest.arrow;
}

test('under the pointer the words of a line keep their colour, and the sweep over them goes on as their number and the time change', async (t) => {
  const { page, turn } = await working(t, 'concise');
  const running = (count) => turn(...Array.from({ length: count }, (_, nth) => read(`t${nth}`, 1000 + nth, false)));
  await page.evaluate(
    (items) =>
      window.fixture.set({ items, spinner: { active: true, mode: 'tool-use', startedAt: Date.now() - 5_000 } }),
    running(9)
  );
  const before = await page.evaluate(() => {
    const glint = document.querySelector('.turn-work [data-slot="text-shimmer-glint"]');
    const [sweep] = glint.getAnimations();
    window.sweep = () => {
      const now = document.querySelector('.turn-work [data-slot="text-shimmer-glint"]');
      const { duration } = sweep.effect.getComputedTiming();
      return {
        same: now === glint && now.getAnimations()[0] === sweep,
        state: sweep.playState,
        start: sweep.startTime,
        duration,
      };
    };
    return sweep.ready.then(window.sweep);
  });
  assert.equal(before.state, 'running');
  const time = () => page.evaluate(() => document.querySelector('.turn-work .live-activity-meta').textContent);
  const was = await time();
  assert.ok(await pointedAt(page, '.turn-work > button'), 'the arrow answers the pointer');
  await page.evaluate((items) => window.fixture.set({ items }), running(10));
  await new Promise((resolve) => setTimeout(resolve, 1_100));
  assert.match(
    await page.evaluate(() => document.querySelector('.turn-work .live-activity-words').textContent),
    /10 files/
  );
  assert.notEqual(await time(), was, 'the time went on');
  assert.deepEqual(await page.evaluate(() => window.sweep()), before, 'the sweep is the one that ran');

  const why = { kind: 'thought', id: 'r', text: '**The reason**\n\nWhy so.', startedAt: at + 500, at: at + 900 };
  const over = turn(why, read('t0', 1000), say('a', 'The answer.', 3000), done('a'));
  await page.evaluate((items) => window.fixture.set({ items, busy: false }), over);
  await page.evaluate(() => window.fixture.settle());
  assert.ok(await pointedAt(page, '.turn-work > button'), 'and of a line whose work is over');
  await page.evaluate(() => window.fixture.style('full'));
  await page.evaluate(() => window.fixture.settle());
  assert.ok(await pointedAt(page, '.tool-activity-header'), 'and of a group');
  await page.evaluate(() => [...document.querySelectorAll('.tool-activity-header')].at(-1).click());
  await page.evaluate(() => window.fixture.settle());
  await pointedAt(page, '.tool-activity-item-header');
  await pointedAt(page, '.thought-item > .tool-activity-item-header');
});
