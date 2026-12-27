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
