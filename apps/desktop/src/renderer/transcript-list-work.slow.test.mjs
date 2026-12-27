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
