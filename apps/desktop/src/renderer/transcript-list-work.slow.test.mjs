// What one event costs the conversation list, by count and not by time: the rows it measures, the layouts it forces, the
// rows it renders and the rows it keeps mounted. A change costs what changed, in a short conversation and in a very long
// one. In Chrome over the app's own styles.
import assert from 'node:assert/strict';
import test from 'node:test';
import { openedList } from './test-support/transcript-list-page.mjs';

/** The rows a look for the first one in view reads beside those in view. */
const LOOKUP = 8;

for (const rows of [200, 5_000]) {
  test(`an event costs what it changed, with ${rows} rows loaded`, async (t) => {
    const page = await openedList(t, rows);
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
}

test('no frame of a scroll shows a place without its rows, whichever way and however far it goes', async (t) => {
  const page = await openedList(t, 5_000);
  const { heard } = await page.evaluate(() => window.fixture.blankAfter([-60000, 900, 1500, 3000, -900, -4000, 40000]));
  assert.deepEqual(heard, [0, 0, 0, 0, 0, 0, 0], 'px of the view without rows in the frame each scroll is heard');
});

/** The farthest one frame takes the view from where it stands, in views: a paging key goes 0.9, a wheel or a fling set
 *  off from rest up to 1.2. A frame held on the main thread paints it before the list hears of it. */
const STEP = 1.2;

test('from wherever the view stands, the next step finds its rows mounted, though its frame is painted unheard', async (t) => {
  const page = await openedList(t, 5_000);
  const states = await page.evaluate(async (views) => {
    const { settle, frame, set, scroll, reach, follow, pause, view, atReveal, rowOf, mounted } = window.fixture;
    const seen = [];
    const look = (name) => seen.push({ name, ...reach(views) });
    const height = view().clientHeight;
    look('at the followed end');
    const revealed = atReveal(() => reach(views));
    set({ visit: 1 });
    seen.push({ name: 'as a visit is shown', ...(await revealed) });
    window.fixture.piece();
    look('as a piece streams in');
    await settle();
    look('after it');
    window.fixture.tool();
    look('as a tool call lands');
    await settle();
    look('after it');
    pause();
    for (const way of [-1, 1, -1]) {
      for (let at = 0; at < (way < 0 ? 40 : 25); at += 1) {
        scroll(way * height * 0.13);
        await frame();
        look(`${at + 1} slow steps ${way < 0 ? 'up' : 'down'}`);
      }
    }
    await settle();
    look('at rest in the history');
    scroll(-60_000);
    await frame();
    look('after a jump up');
    // The rows ready above are let go of, and a card opened just over the view shuts again.
    const over = mounted()
      .filter((key) => rowOf(key).getBoundingClientRect().bottom < 0)
      .slice(-12);
    const nudges = (px) => Object.fromEntries(over.map((key, at) => [key, { name: `n${at}`, px }]));
    set({ nudges: nudges(90) });
    await settle();
    look('as the rows above have grown');
    set({ nudges: nudges(0) });
    await Promise.resolve();
    await frame();
    look('as they are short again');
    set({ dock: 420 });
    await settle();
    look('over a tall dock');
    set({ dock: 0 });
    await frame();
    look('as the dock goes');
    set({ active: false });
    await frame();
    const back = atReveal(() => reach(views));
    set({ active: true, visit: 2 });
    seen.push({ name: 'as the hidden view is shown again', ...(await back) });
    await settle();
    look('after it');
    follow();
    await frame();
    await frame();
    look('back at the end');
    return seen;
  }, STEP);
  assert.deepEqual(
    states.filter(({ up, down }) => up > 0 || down > 0),
    [],
    'px of the view one step would paint without rows'
  );
  await page.setViewport({ width: 1100, height: 1400, deviceScaleFactor: 1 });
  const taller = await page.evaluate(async (views) => {
    await window.fixture.frame();
    await window.fixture.frame();
    return window.fixture.reach(views);
  }, STEP);
  assert.deepEqual(taller, { up: 0, down: 0 }, 'in a view grown taller');
});

test('steps as far as one frame goes, one after another, are painted with their rows before they are heard', async (t) => {
  const page = await openedList(t, 5_000);
  const run = (steps, wheel) => page.evaluate((...args) => window.fixture.blankAfter(...args), steps, wheel);
  const pages = Array.from({ length: 24 }, (_, at) => (at < 12 || at % 3 === 0 ? -1 : 1) * 900 * STEP);
  const none = pages.map(() => 0);
  assert.deepEqual(await run(pages), { unheard: none, heard: none }, 'pages');
  await page.evaluate(() => window.fixture.settle());
  // A wheel under way goes farther than its first step, in px, while a frame is held.
  const turns = [-1000, ...Array.from({ length: 12 }, (_, at) => (at < 8 ? -2000 : 2000))];
  const still = turns.map(() => 0);
  assert.deepEqual(await run(turns, true), { unheard: still, heard: still }, 'a wheel');
});

test('rows that come in above a view near the end leave it where the reader scrolled it', async (t) => {
  const page = await openedList(t, 5_000);
  const moved = await page.evaluate(async () => {
    const { frame, wheel, scroll, rowOf, mounted } = window.fixture;
    const last = mounted().at(-1);
    const top = () => rowOf(last).getBoundingClientRect().top;
    const off = [];
    for (const by of [-1, -8, -160, -160, -160, -160]) {
      const from = top();
      const rows = mounted().length;
      wheel(-1);
      scroll(by);
      await frame();
      off.push({ by, off: Math.round(top() - from + by), came: mounted().length > rows });
    }
    return off;
  });
  assert.ok(
    moved.some(({ came }) => came),
    'rows came in on the way'
  );
  assert.deepEqual(
    moved.filter(({ off }) => off !== 0),
    []
  );
});

test('a view shown again at its end mounts the rows it paints, and those past it once it has painted', async (t) => {
  const page = await openedList(t, 5_000);
  const got = await page.evaluate(async (views) => {
    const { settle, frame, set, atReveal, mounted, view, rowOf, reach } = window.fixture;
    const look = () => {
      const box = view().getBoundingClientRect();
      const rows = mounted().map((key) => rowOf(key).getBoundingClientRect());
      return {
        rows: rows.length,
        inView: rows.filter(({ top, bottom }) => bottom > box.top && top < box.bottom).length,
        above: Math.round(box.top - rows[0].top),
        tallest: Math.round(Math.max(...rows.map(({ height }) => height))),
        rendered: window.work.rendered,
      };
    };
    const before = look();
    set({ active: false });
    await frame();
    window.work.reset();
    const shown = atReveal(look);
    set({ active: true, visit: 1 });
    const revealed = await shown;
    await settle();
    return { before, revealed, after: look(), reach: reach(views) };
  }, STEP);
  t.diagnostic(JSON.stringify(got));
  const { before, revealed, after, reach } = got;
  assert.equal(revealed.inView, before.inView, 'the view is full as it is shown');
  assert.ok(
    revealed.above <= 300 + revealed.tallest,
    `${revealed.above} px of rows above the view are mounted with it`
  );
  assert.ok(revealed.rendered <= revealed.rows * 2, `${revealed.rows} rows are rendered ${revealed.rendered} times`);
  assert.equal(after.rows, before.rows, 'the rows past the view are mounted again');
  assert.deepEqual(reach, { up: 0, down: 0 }, 'px of the view one step would paint without rows');
});

test('a view that stays covered asks for no frame, and mounts the rows past it once it is shown', async (t) => {
  const page = await openedList(t, 5_000);
  const got = await page.evaluate(async () => {
    const { settle, frame, set, atReveal, mounted, view } = window.fixture;
    const request = window.requestAnimationFrame;
    // The frames asked for while 20 go by, the page's own among them.
    const asked = async () => {
      let count = 0;
      window.requestAnimationFrame = (callback) => {
        count += 1;
        return request.call(window, callback);
      };
      for (let at = 0; at < 20; at += 1) await new Promise((resolve) => request.call(window, resolve));
      window.requestAnimationFrame = request;
      return count;
    };
    const before = mounted().length;
    const atRest = await asked();
    set({ active: false });
    await frame();
    set({ active: true, visit: 1, provisional: true });
    await settle();
    const covered = { asked: await asked(), hidden: view().style.visibility === 'hidden', rows: mounted().length };
    const shown = atReveal(() => mounted().length);
    set({ provisional: false });
    const revealed = await shown;
    await settle();
    return { before, atRest, covered, revealed, after: mounted().length };
  });
  t.diagnostic(JSON.stringify(got));
  assert.ok(got.covered.hidden, 'a stored preview stays covered');
  assert.equal(got.covered.asked, got.atRest, 'frames asked for under the cover, against a view at rest');
  assert.ok(got.covered.rows < got.before, 'the rows past the view wait for it to be shown');
  assert.ok(got.revealed < got.before, 'and are not mounted with it');
  assert.equal(got.after, got.before, 'they are mounted once it has painted');
});

test('one row that grows out of view, or a view hidden and shown again, mounts and lets go of no row', async (t) => {
  const page = await openedList(t, 5_000);
  const got = await page.evaluate(async () => {
    const { settle, frame, set, scroll, pause, view, atReveal, rowOf, mounted, piece } = window.fixture;
    pause();
    for (const by of [-60_000, -900, -900]) {
      scroll(by);
      await frame();
    }
    await settle();
    const before = mounted();
    const over = before.findLast((key) => rowOf(key).getBoundingClientRect().bottom < -300);
    const under = before.find((key) => rowOf(key).getBoundingClientRect().top > view().clientHeight + 300);
    set({ nudges: { [over]: { name: 'over', px: 60 } } });
    await settle();
    const grownAbove = mounted();
    set({ nudges: { [over]: { name: 'over', px: 60 }, [under]: { name: 'under', px: 60 } } });
    await settle();
    const grownBelow = mounted();
    scroll(-200);
    await frame();
    set({ active: false });
    await frame();
    const shown = atReveal(mounted);
    set({ active: true, visit: 1 });
    const revealed = await shown;
    await settle();
    piece();
    await settle();
    return { before, grownAbove, grownBelow, revealed, after: mounted() };
  });
  assert.deepEqual(got.grownAbove, got.before, 'a row above the view grew');
  assert.deepEqual(got.grownBelow, got.before, 'a row below the view grew');
  assert.deepEqual(got.after, got.revealed, 'the view was shown again, and a piece streamed in under it');
});
