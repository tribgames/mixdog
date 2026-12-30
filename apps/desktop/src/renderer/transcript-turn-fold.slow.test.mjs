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

async function working(t, style, ratio, rows = 40) {
  const page = await openedList(t, rows, { style, ratio, virtualTime: true });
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

test('what is pressed at the followed end stands still however often and quickly it is pressed, in an earlier turn too', async (t) => {
  for (const [style, ratio] of [
    ['full', 1],
    ['concise', 1.25],
  ]) {
    // The rows over them are never all in the view: at its first row nothing holds a line that what is over it leaves.
    const { page, turn } = await working(t, style, ratio, 160);
    const result = 'a line of the file\n'.repeat(12);
    const calls = [1, 2, 3].map((n) => ({ ...read(`t${n}`, n * 1000), result }));
    const items = turn(...calls, say('a1', LONG, 5000), done('a1'));
    items.push({ kind: 'user', id: 'q2', text: 'And?', at: at + 800_000 }, read('n0', 801_000));
    const { rounds, moved, quick } = await page.evaluate(async (first) => {
      const { fixture } = window;
      fixture.set({ items: first, busy: true });
      await fixture.settle();
      const topOf = (node) => node.getBoundingClientRect().top;
      /** Presses `node`, runs `frames` frames, and answers how far from `from` it has been. */
      const press = async (node, frames, from = topOf(node)) => {
        let most = 0;
        node.click();
        for (let at = 0; at < frames; at += 1) {
          await fixture.frame();
          most = Math.max(most, Math.abs(topOf(node) - from));
        }
        return most;
      };
      const lineOver = (key) => fixture.rowOf(key).querySelector('.turn-work > button');
      const line = lineOver(fixture.pane.rows.filter((row) => row._tag === 'TurnWork').at(-2).key);
      const from = topOf(line);
      const top = fixture.view().scrollTop;
      const rounds = [];
      // Some of them before the motion of the last has ended, and with calls coming under it.
      for (const frames of [30, 30, 30, 30, 4, 7, 4, 7]) {
        const call = { ...first.at(-1), id: `n${rounds.length + 1}` };
        fixture.set({ items: [...fixture.state().items, call] });
        rounds.push(await press(line, frames, from));
      }
      await fixture.settle();
      const moved = [topOf(line) - from, fixture.view().scrollTop - top];
      await press(line, 30);
      const view = fixture.view();
      const [one, two] = document.querySelectorAll('.tool-activity-item-toggle[aria-expanded="false"]');
      const quick = [];
      const foot = view.getBoundingClientRect().bottom;
      // While the one over it still moves, a little or far, and with the room of some shut before under them.
      for (const frames of [4, 4, 4, 5, 3, 5, 6, 3, 2, 7, 2, 2, 5, 2, 8, 6, 1, 2, 7, 3, 4, 1, 6]) {
        await press(one, frames);
        const inView = topOf(two) < foot;
        const moved = await press(two, 30);
        if (inView) quick.push(moved);
      }
      return { rounds, moved, quick };
    }, items);
    assert.ok(Math.max(...rounds) < 1, `${style}: the line moved by ${rounds}`);
    assert.ok(Math.max(...moved.map(Math.abs)) < 1, `${style}: the rounds leave it, and the view, ${moved} off`);
    assert.ok(quick.length > 10, `${style}: ${quick.length} are pressed in view`);
    // One is pressed up to a device pixel off its place, and kept as near.
    assert.ok(Math.max(...quick) < 1.5, `${style}: a call moved by ${quick} as the one over it opens or shuts`);
  }
});

const PLACES = { PC: { style: 'full', width: 1100 }, phone: { style: 'concise', width: 412 } };
for (const [where, { style, width }] of Object.entries(PLACES))
  test(`a call pressed while the one over it still moves stands, whichever of them opens or shuts, in the middle and at the end (${where})`, async (t) => {
    const page = await openedList(t, 40, { style, width, virtualTime: true });
    const result = 'a line of the file\n'.repeat(12);
    const calls = [1, 2, 3].map((n) => ({ ...read(`t${n}`, n * 1000), result }));
    const seen = await page.evaluate(
      async (own, after) => {
        const { fixture } = window;
        const base = fixture.state().items.slice(0, -1);
        const topOf = (node) => node.getBoundingClientRect().top;
        const seen = {};
        for (const place of ['middle', 'end']) {
          fixture.set({ items: [...base, ...own, ...(place === 'middle' ? after : [])], liveItem: null, busy: true });
          await fixture.settle();
          const work = fixture.pane.rows.filter((row) => row._tag === 'TurnWork').at(-2).key;
          const line = fixture.rowOf(work).querySelector('.turn-work > button');
          if (line.ariaExpanded !== 'true') line.click();
          await fixture.settle();
          const view = fixture.view();
          for (const first of ['opens', 'shuts'])
            for (const second of ['opens', 'shuts'])
              for (const apart of [1, 2, 4, 7]) {
                const heads = () =>
                  fixture.rowOf('work:t1:tool-activity').querySelectorAll('.tool-activity-item-toggle');
                const stand = async (head, open) => {
                  if ((head.ariaExpanded === 'true') !== open) head.click();
                  await fixture.settle();
                };
                await stand(heads()[0], first === 'shuts');
                await stand(heads()[1], second === 'shuts');
                const [one, two] = heads();
                // Up and back: no room of the case before is left under the rows.
                await fixture.leaveEnd(600);
                await fixture.leaveEnd(-9999);
                if (place === 'end') fixture.follow();
                else await fixture.leaveEnd(300 - topOf(one));
                await fixture.settle();
                one.click();
                for (let at = 0; at < apart; at += 1) await fixture.frame();
                const from = topOf(two);
                const box = view.getBoundingClientRect();
                const inView = from > box.top && from < box.bottom;
                two.click();
                let most = 0;
                for (let at = 0; at < 40; at += 1) {
                  await fixture.frame();
                  most = Math.max(most, Math.abs(topOf(two) - from));
                }
                seen[`${place}: ${second} ${apart} frames after the one over it ${first}`] = { most, inView };
              }
        }
        return seen;
      },
      [
        prompt,
        ...calls,
        say('a1', 'Done.', 5000),
        done('a1'),
        { kind: 'user', id: 'q2', text: 'And?', at: at + 800_000 },
        read('n0', 801_000),
      ],
      [say('a2', LONG.repeat(6), 803_000)]
    );
    const cases = Object.entries(seen);
    t.diagnostic(JSON.stringify(cases.filter(([, { inView }]) => !inView).map(([label]) => label)));
    assert.deepEqual(
      cases.filter(([, { most }]) => most >= 1.5).map(([label, { most }]) => `${label}: by ${most.toFixed(1)}px`),
      []
    );
  });

test('a header that has landed holds nothing: at another width the line read at the top of the view stands', async (t) => {
  const { page, turn } = await working(t, 'full');
  const items = turn(say('a1', LONG.repeat(9), 1000), done('a1'));
  items.push({ kind: 'user', id: 'q2', text: 'And?', at: at + 800_000 });
  items.push({ ...read('t1', 801_000), result: 'a line of the file\n'.repeat(12) }, say('a2', LONG.repeat(9), 803_000));
  await page.evaluate(async (next) => {
    const { fixture } = window;
    fixture.set({ items: next, busy: false });
    await fixture.settle();
    await fixture.leaveEnd(700);
    [...document.querySelectorAll('.turn-work > button')].at(-1).click();
    await fixture.settle();
    const call = [...document.querySelectorAll('.tool-activity-item-toggle')].at(-1);
    await fixture.leaveEnd(fixture.view().getBoundingClientRect().height * 0.75 - call.getBoundingClientRect().top);
    call.click();
    await fixture.settle();
    const port = fixture.view().getBoundingClientRect().top;
    const words = [...document.querySelectorAll('.markdown p')].find((p) => p.getBoundingClientRect().bottom > port);
    const { left, top } = words.getBoundingClientRect();
    window.over = port - top;
    window.read = document.caretRangeFromPoint(left + 1, port + 40);
    window.readAt = () => {
      const { startContainer, startOffset } = window.read;
      const range = document.createRange();
      range.setStart(startContainer, startOffset);
      range.setEnd(startContainer, startOffset + 1);
      return range.getBoundingClientRect().top;
    };
  }, items);
  const [before, over] = await page.evaluate(() => [window.readAt(), window.over]);
  assert.ok(over > 100, `a text goes on over the top of the view (${over}px)`);
  await page.setViewport({ width: 520, height: 900 });
  await page.evaluate(() => window.fixture.settle());
  const moved = (await page.evaluate(() => window.readAt())) - before;
  assert.ok(Math.abs(moved) < 40, `the text read moved ${moved}px`);
});

test('work shut again at the end is followed there while a text elsewhere is still to be parsed', async (t) => {
  const { page, turn } = await working(t, 'concise');
  const items = turn(read('t1', 1000), say('a1', LONG, 3000), read('t2', 5000), say('a2', LONG, 7000));
  const follows = await page.evaluate(async (next) => {
    const { fixture } = window;
    fixture.set({ items: next, busy: true });
    await fixture.settle();
    const parsing = fixture.pane.rows.filter((row) => row._tag === 'UserMessage').at(-1).key;
    fixture.set({ nudges: { [parsing]: { px: 0, name: 'parse', pending: true } } });
    const line = [...document.querySelectorAll('.turn-work > button')].at(-1);
    const seen = [];
    for (let press = 0; press < 2; press += 1) {
      line.click();
      await fixture.settle();
      seen.push(fixture.pane.follow.followingRef.current);
    }
    return seen;
  }, items);
  assert.deepEqual(follows, [false, true]);
});

test('lines that shut together at the followed end leave the rows over the first of them where they stand', async (t) => {
  const { page, turn } = await working(t, 'full');
  const items = turn(read('t1', 1000), say('a1', 'The first.', 3000), done('a1'));
  items.push({ kind: 'user', id: 'q2', text: 'And?', at: at + 800_000 });
  items.push(read('t2', 801_000), read('t3', 802_000), say('a2', 'The second.', 803_000));
  await page.evaluate((next) => window.fixture.set({ items: next, busy: false }), items);
  const places = await page.evaluate(async () => {
    const { fixture } = window;
    fixture.expandAll();
    await fixture.settle();
    const line = [...document.querySelectorAll('.turn-work > button')].at(-2);
    const seen = [line.getBoundingClientRect().top];
    fixture.expandAll();
    for (let at = 0; at < 30; at += 1) {
      await fixture.frame();
      seen.push(line.getBoundingClientRect().top);
    }
    return seen;
  });
  assert.ok(places[0] > 0, 'the first line is in view');
  const worst = Math.max(...places.map((place) => Math.abs(place - places[0])));
  assert.ok(worst < 1, `it moved ${worst}px: ${places.join(', ')}`);
});

test('the view goes on with its end as the composer grows over work opened there', async (t) => {
  const page = await openedList(t, 0, { style: 'concise', virtualTime: true });
  const items = [prompt, read('t1', 1000), say('a1', LONG, 3000), read('t2', 5000)];
  const shown = { items, liveItem: null, dock: 100 };
  const ends = await page.evaluate(async (first) => {
    const { fixture } = window;
    const view = fixture.view();
    const end = () => [
      fixture.pane.follow.followingRef.current,
      Math.round(view.scrollHeight - view.clientHeight - view.scrollTop),
    ];
    fixture.set(first);
    await fixture.settle();
    document.querySelector('.turn-work > button').click();
    await fixture.settle();
    const fits = view.scrollHeight - view.clientHeight;
    fixture.set({ dock: 760 });
    await fixture.settle();
    return { fits, scrolls: view.scrollHeight - view.clientHeight, end: end() };
  }, shown);
  assert.equal(ends.fits, 0, 'what opened fits in the view');
  assert.ok(ends.scrolls > 20, 'until the composer takes the room');
  assert.deepEqual(ends.end, [true, 0]);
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

/** The line over the last turn's work as it is drawn, frame by frame from before `changes` until its words stand; no longer
 *  than 800 ms each, since after a second of silence it says that the model thinks (working-line.ts SILENCE_MS). */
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
      const since = performance.now();
      for (let still = 0; still < 60 && performance.now() - since < 800; ) {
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
  assert.match(
    await time.evaluate((node) => node.textContent),
    /^\d+s$/,
    'one that goes on says how long, until it ends'
  );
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
