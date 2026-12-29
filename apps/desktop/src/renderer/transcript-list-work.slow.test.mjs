// What one event costs the conversation list, by count and not by time: the rows it measures, the layouts it forces, the
// rows it renders and the rows it keeps mounted. A change costs what changed, however long the conversation is. In Chrome
// over the app's own styles.
import assert from 'node:assert/strict';
import test from 'node:test';
import { openedList } from './test-support/transcript-list-page.mjs';

/** The rows a look for the first one in view reads beside those in view. */
const LOOKUP = 8;

test('an event costs what it changed, with 5,000 rows loaded', async (t) => {
  const page = await openedList(t, 5_000);
  const cost = async (...act) => {
    const got = await page.evaluate((args) => window.fixture.cost(...args), act);
    t.diagnostic(`${act.join(' ')}: ${JSON.stringify(got)}`);
    return got;
  };
  const oneRow = (label, got) => {
    assert.ok(got.measured <= 1, `${label}: one row changed, ${got.measured} are measured`);
    assert.ok(got.forced <= got.changes, `${label}: ${got.changes} changes force ${got.forced} layouts`);
    assert.ok(got.reads <= got.changes + 1, `${label}: ${got.changes} changes read the row ${got.reads} times`);
  };
  const inView = (label, got) =>
    assert.ok(got.measured <= got.inView + LOOKUP, `${label}: ${got.measured} rows measured, ${got.inView} in view`);

  // The end followed.
  oneRow('a frame of a fade', await cost('fade'));
  const piece = await cost('piece');
  oneRow('a streamed piece', piece);
  assert.ok(piece.rendered <= 2, `a piece renders the reply and the working line, not ${piece.rendered} rows`);
  // The view, and what stands ready past it, above alone at the end.
  assert.ok(piece.mounted <= piece.inView * 3.75, `${piece.mounted} rows mounted, ${piece.inView} in view`);
  const tool = await cost('tool');
  inView('a tool event', tool);
  // Its rows ease in over a few frames, each reading the rows that move.
  assert.ok(tool.reads <= tool.inView * 12, `a tool event reads rows ${tool.reads} times`);
  assert.ok(tool.rendered <= 16, `a tool event renders rows ${tool.rendered} times`);

  // The reader up in the history.
  await page.evaluate(() => window.fixture.leaveEnd(3000));
  const scrolled = await cost('scroll', -40);
  inView('a scroll', scrolled);
  assert.ok(scrolled.mounted <= scrolled.inView * 6.5, `${scrolled.mounted} mounted, ${scrolled.inView} in view`);
  const below = await cost('piece');
  oneRow('a piece below the view', below);
  assert.ok(below.rendered <= 2, `a piece below the view renders ${below.rendered} rows`);
  const toolBelow = await cost('tool');
  inView('a tool event below the view', toolBelow);
  assert.ok(toolBelow.rendered <= 6, `a tool event below the view renders rows ${toolBelow.rendered} times`);
});

test('no frame of a scroll shows a place without its rows, whichever way and however far it goes', async (t) => {
  const page = await openedList(t, 5_000);
  const { heard } = await page.evaluate(() => window.fixture.blankAfter([-60000, 900, 1500, 3000, -900, -4000, 40000]));
  assert.deepEqual(heard, [0, 0, 0, 0, 0, 0, 0], 'px of the view without rows in the frame each scroll is heard');
});

/** A conversation of short replies: no row reaches far past the view. */
const replies = (id) =>
  Array.from({ length: 40 }, (_, turn) => [
    { kind: 'user', id: `${id}-u${turn}`, text: `Prompt ${turn}`, at: turn * 10 + 1 },
    {
      kind: 'assistant',
      id: `${id}-r${turn}`,
      text: `Paragraph of the reply ${turn}, which wraps.\n\n- one item\n\n`.repeat(1 + ((turn * 5) % 3)),
      at: turn * 10 + 2,
    },
  ]).flat();

for (const width of [1100, 412])
  test(`the first step of a reader finds its rows from the frame an opening is shown in, ${width} px wide`, async (t) => {
    const page = await openedList(t, 12, { worker: true, width });
    const blanks = {};
    let count = 0;
    for (const [gesture, begin, views, later] of [
      ['PageUp', 'key', 0.9, 0],
      ['a fast wheel', 'wheel', 1.2, 0],
      ['a fling', 'finger', 1.2, 0],
      ['a finger that rests, then a fling', 'finger', 1.2, 30],
    ])
      for (const where of ['end', 'middle', 'end again', 'middle again'])
        for (const way of where.startsWith('end') ? [-1] : [-1, 1]) {
          count += 1;
          const steps = Array(3).fill(way * views);
          blanks[`${gesture} ${way < 0 ? 'up' : 'down'}, ${where}`] = await page.evaluate(
            async (items, middle, again, ...reader) => {
              const { fixture } = window;
              const open = () => {
                fixture.enter(items);
                if (!middle) return;
                fixture.pane.follow.pause();
                fixture.openPlace(items[41].id, { top: 'center' });
              };
              fixture.follow();
              await fixture.settle();
              if (!again) return fixture.blankAtOpening(open, ...reader);
              open();
              await fixture.settle();
              await fixture.leave();
              return fixture.blankAtOpening(fixture.comeBack, ...reader);
            },
            replies(`w${width}-${count}`),
            where.startsWith('middle'),
            where.endsWith('again'),
            begin,
            steps,
            later
          );
        }
    const none = Object.fromEntries(Object.keys(blanks).map((name) => [name, [0, 0, 0]]));
    assert.deepEqual(blanks, none, 'px of the view without rows, as each step is painted');
  });

test('a row that changes once the frame is laid out leaves the end where it was in that frame', async (t) => {
  const page = await openedList(t, 12, { worker: true, items: replies('late') });
  const seen = await page.evaluate(async () => {
    const { fixture } = window;
    await fixture.lateRow(60);
    return fixture.lateRowGrows(4);
  });
  assert.deepEqual(seen, { gaps: [0, 0, 0, 0], grown: 60 });
});
