// The rows above a followed end come and go while its reader's wheel turns: the core gives the tail anew from its newest
// records, and the page above it returns a moment later. The wheel alone moves the rows in view, whichever of the two
// falls in its gesture. Read as painted, frame by frame, in Chrome over the real workspace.
import assert from 'node:assert/strict';
import test from 'node:test';
import { launchSwitchBrowser, openSwitchPage, paneFrames } from './test-support/session-switch-rig.mjs';

let browser;
test.before(async () => {
  browser = await launchSwitchBrowser({ virtualTime: true });
});
test.after(() => browser?.close());

/** Session A at its followed end while a turn runs, every page above asked of the core left unanswered from here on. */
async function following(t) {
  const p = await openSwitchPage(browser, { virtualTime: true });
  t.after(async () => {
    const { errors } = p;
    await p.close();
    assert.deepEqual(errors, []);
  });
  const [rest] = await p.act(({ rig } = window) => {
    rig.core.seed('A', 120, { tools: 1 });
    rig.core.prompt('A');
    rig.ws.open(rig.ws.session('A'));
  });
  await p.run(() => window.rig.core.hold());
  return { p, rest };
}

const reread = ({ core }) => core.reread('A');
const land = ({ core }) => core.release();
const PX = 1000;

/** The same with the tail given anew: the page above it is asked for. */
async function awaitingPage(t, anewly = reread) {
  const { p, rest: before } = await following(t);
  const anew = paneFrames(await p.frames(anewly, { count: 30, rest: false }));
  for (const [at, view] of anew.entries())
    assert.deepEqual([view.following, view.gap, view.offsets], [true, 0, before.offsets], `tail anew, frame ${at + 1}`);
  const rest = anew.at(-1);
  assert.ok(rest.height < before.height - PX, `the rows above are let go (${before.height} to ${rest.height}px)`);
  assert.ok(await p.run(() => window.rig.core.pendingCount() > 0), 'the page above is asked for');
  return { p, rest };
}

/** How far down the rows of `view` stand from where `from` has them: every row both show, by the same. */
function movedBy(from, view, label) {
  const shared = Object.keys(from.offsets).filter((key) => key in view.offsets);
  assert.ok(shared.length > 0, `${label}: none of the rows that were in view is (${view.gap}px off the end)`);
  const by = view.offsets[shared[0]] - from.offsets[shared[0]];
  for (const key of shared)
    assert.ok(Math.abs(view.offsets[key] - from.offsets[key] - by) <= 0.2, `${label}: ${key} moved apart`);
  return by;
}

/** The wheel notches `turned` ([frame, px up]) are all that moves the rows of `frames` from `rest`. */
function assertWheelAlone(t, rest, frames, turned) {
  t.diagnostic(JSON.stringify(frames.map((view) => [view.top, view.gap, view.height, view.following])));
  for (const [at, view] of frames.entries()) {
    const wheeled = turned.reduce((sum, [frame, px]) => (at + 1 >= frame ? sum + px : sum), 0);
    const by = movedBy(rest, view, `frame ${at + 1}`);
    assert.ok(Math.abs(by - wheeled) <= 1, `frame ${at + 1}: the rows moved ${by}px for a wheel of ${wheeled}px`);
  }
}

for (const [label, anewly] of [
  ['a tail read again', reread],
  ['a snapshot sent in place of the frames a slow reader is behind on', ({ core }) => core.resync('A')],
])
  test(`the page above ${label} lands as a wheel up at the followed end begins: the reader leaves the end by the wheel alone`, async (t) => {
    const { p, rest } = await awaitingPage(t, anewly);
    const frames = paneFrames(
      await p.frames(({ nudge }) => nudge('pane-1', -10), {
        count: 40,
        at: { 3: land, 6: ({ nudge }) => nudge('pane-1', -31) },
      })
    );
    assertWheelAlone(t, rest, frames, [
      [1, 10],
      [6, 31],
    ]);
    const left = frames.at(-1);
    assert.ok(left.height > rest.height + PX, 'the page landed');
    assert.deepEqual(
      [left.following, Math.round(left.gap)],
      [false, 41],
      'they have left the end by what they scrolled'
    );
  });

for (const [when, turned] of [
  ['before the reader has left the end', [10, 8, 20]],
  ['once the reader has left the end', [10, 31, 20]],
  ['with the reader off the end from the first notch', [60, 8, 20]],
])
  test(`the tail is read anew as a wheel up at the followed end begins, and its page lands ${when}: the wheel alone moves the rows`, async (t) => {
    const { p, rest } = await following(t);
    const notch = (px) => `({ nudge }) => nudge('pane-1', -${px})`;
    const [first, second, third] = turned;
    const frames = paneFrames(
      await p.frames(notch(first), { count: 40, at: { 3: reread, 6: notch(second), 9: land, 12: notch(third) } })
    );
    assertWheelAlone(t, rest, frames, [
      [1, first],
      [6, second],
      [12, third],
    ]);
    assert.ok(Math.min(...frames.map((view) => view.height)) < rest.height - PX, 'the rows above were let go');
    assert.equal(frames.at(-1).following, false);
  });

for (const px of [36, 100])
  test(`the page above lands under a reader who has just wheeled ${px}px off the end: their rows stay where they are`, async (t) => {
    // The browser's own wheel, in real time: its scroll goes on past the notch.
    const own = await launchSwitchBrowser();
    t.after(() => own.close());
    const p = await openSwitchPage(own);
    await p.act(({ rig } = window) => {
      rig.core.seed('A', 120, { tools: 1 });
      rig.core.prompt('A');
      rig.ws.open(rig.ws.session('A'));
    });
    await p.run(() => window.rig.core.hold());
    await p.run(() => window.rig.core.reread('A'));
    await p.page.waitForFunction(() => window.rig.core.pendingCount() > 0);
    await p.page.mouse.move(500, 300);
    const read = p.page.evaluate(
      (tall) =>
        new Promise((resolve) => {
          const { rig } = window;
          const views = [];
          let landed = 0;
          const frame = () => {
            const [view] = rig.view();
            views.push({ offsets: view.offsets, gap: view.gap, height: view.height, following: view.following });
            if (!view.following && !landed) {
              landed = views.length;
              setTimeout(() => rig.core.release());
            }
            if (landed && view.height > views[0].height + tall && views.length > landed + 60)
              resolve({ views, landed });
            else requestAnimationFrame(frame);
          };
          frame();
        }),
      PX
    );
    await p.page.mouse.wheel({ deltaY: -px });
    const { views, landed } = await read;
    const [rest] = views;
    for (const [at, view] of views.entries()) {
      if (at + 1 < landed) continue;
      const by = movedBy(rest, view, `frame ${at + 1}`);
      assert.ok(Math.abs(by - px) <= 1, `frame ${at + 1}: the rows stand ${by}px down for a wheel of ${px}px`);
    }
    assert.deepEqual([views.at(-1).following, Math.round(views.at(-1).gap)], [false, px]);
    assert.deepEqual(p.errors, []);
  });

const wheelUp = ({ nudge }) => nudge('pane-1', -20);
/** Up by a scroll key, whose window outlasts what the list holds for its scroll. */
const keyUp = () => {
  const log = document.querySelector('.persistent-pane-surface:not([data-retained]) .transcript');
  log.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowUp', bubbles: true, cancelable: true }));
  log.scrollTop -= 20;
  log.dispatchEvent(new Event('scroll'));
};
for (const [label, from, up, change, second] of [
  ['the rows above are let go between two notches', following, wheelUp, reread, 9],
  ['the page above lands between two notches', awaitingPage, wheelUp, land, 9],
  ['the rows above are let go between two presses of a scroll key', following, keyUp, reread, 30],
  ['the page above lands between two presses of a scroll key', awaitingPage, keyUp, land, 30],
])
  test(`${label}, neither of which leaves the followed end alone: they add up`, async (t) => {
    const { p, rest } = await from(t);
    const frames = paneFrames(await p.frames(up, { count: 60, at: { 3: change, [second]: up } }));
    assertWheelAlone(t, rest, frames, [
      [1, 20],
      [second, 20],
    ]);
    const left = frames.at(-1);
    assert.ok(Math.abs(left.height - rest.height) > PX, 'the rows above changed');
    assert.deepEqual([left.following, Math.round(left.gap)], [false, 40]);
  });

test('the end is taken back by a wheel down while a landed page is still held for it: rows that change above then move nothing', async (t) => {
  const { p, rest } = await awaitingPage(t);
  const frames = paneFrames(
    await p.frames(({ nudge }) => nudge('pane-1', -60), {
      count: 60,
      at: { 3: land, 6: ({ nudge }) => nudge('pane-1', 60), 9: reread },
    })
  );
  assertWheelAlone(t, rest, frames, [
    [1, 60],
    [6, -60],
  ]);
  assert.deepEqual([frames.at(-1).following, frames.at(-1).gap <= 1], [true, true]);
});

test('the rows above change once the gesture is over and what it held has still to land: they stay until the end is taken back', async (t) => {
  // The scroll of one notch goes on for some frames: what is held for it lands 250 ms after the last of them.
  const step = () => {
    document.querySelector('.persistent-pane-surface:not([data-retained]) .transcript').scrollTop -= 2;
  };
  const ramp = Object.fromEntries([4, 5, 6, 7, 8, 9, 10].map((frame) => [frame, step]));
  for (const change of [20, 22]) {
    const { p, rest } = await following(t);
    const frames = paneFrames(
      await p.frames(({ nudge }) => nudge('pane-1', -4), { count: 60, at: { 2: reread, ...ramp, [change]: land } })
    );
    t.diagnostic(JSON.stringify(frames.map((view) => [view.top, view.gap, view.height, view.time])));
    const back = frames.findIndex((view, at) => at > 10 && view.gap <= 1);
    assert.ok(back > change, 'the page landed before the end was taken back');
    for (const [at, view] of frames.entries()) {
      const by = movedBy(rest, view, `change ${change}, frame ${at + 1}`);
      const wheeled = at >= back ? 0 : 4 + 2 * Math.max(0, Math.min(at + 1, 10) - 3);
      assert.ok(Math.abs(by - wheeled) <= 1, `change ${change}, frame ${at + 1}: the rows stand ${by}px down`);
    }
  }
});

test('a wheel up too small to leave the followed end: the page that lands in it moves no row, and the end is taken back once it is over', async (t) => {
  const { p, rest } = await awaitingPage(t);
  const frames = paneFrames(await p.frames(({ nudge }) => nudge('pane-1', -10), { count: 60, at: { 3: land } }));
  const back = frames.findIndex((view) => view.gap <= 1);
  assert.ok(back > 3, 'the reader holds the view while their wheel turns');
  assertWheelAlone(t, rest, frames.slice(0, back), [[1, 10]]);
  for (const [at, view] of frames.slice(back).entries()) {
    assert.ok(view.following && view.gap <= 1, `frame ${back + at + 1} is at the end (${view.gap}px off)`);
    assert.ok(Math.abs(movedBy(rest, view, `frame ${back + at + 1}`)) <= 1, 'the rows are back where they stood');
  }
  assert.ok(frames.at(-1).height > rest.height + PX, 'the page landed');
});

test('the page above lands as the reader wheels back down to the end: the view stays at the end', async (t) => {
  const { p, rest } = await awaitingPage(t);
  await p.run(() => window.rig.nudge('pane-1', -200));
  const frames = paneFrames(
    await p.frames(({ nudge }) => nudge('pane-1', 120), {
      count: 40,
      at: { 4: ({ nudge }) => nudge('pane-1', 79), 6: land },
    })
  );
  assertWheelAlone(t, rest, frames, [
    [1, 80],
    [4, -79],
  ]);
  assert.ok(frames.at(-1).height > rest.height + PX, 'the page landed');
  assert.deepEqual([frames.at(-1).following, frames.at(-1).gap <= 1], [true, true]);
});
