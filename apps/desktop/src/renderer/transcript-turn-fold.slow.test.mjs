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
