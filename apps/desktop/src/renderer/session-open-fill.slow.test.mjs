import assert from 'node:assert/strict';
import test from 'node:test';
import { paneFrames } from './test-support/session-switch-rig.mjs';
import { describe, one, open, rig } from './test-support/session-switch-transcript.mjs';

// A session entered whose rows are not in hand is covered until the rows that fill its view at the entry position are
// in hand, and then shown in one commit: no frame shows a view partly filled, no row shown goes again, and the composer
// shown from the first frame is the session's own. Its newest records here are a working agent's tool calls, which fold
// into one row: the rows that fill the view come in several pages above them, while more records arrive.

/** Session A, shown; W, a heavy worker never opened: turns of many tool calls, and a running turn calling tools. */
async function worker(t) {
  const p = await rig(t, { width: 1456, height: 792 });
  await p.act(() => {
    const { core, ws } = window.rig;
    core.seed('A', 12);
    for (let n = 0; n < 24; n += 1) core.turn('W', { tools: 30 });
    core.prompt('W');
    for (let n = 0; n < 40; n += 1) core.tool('W', `W-run${n}`);
    ws.open(ws.session('A'));
  });
  await p.run(() => window.rig.core.hold());
  return p;
}

/** Every sixth frame the core answers what was asked meanwhile (the lane, a page), and the worker stores more calls. */
const step = ({ core }) => {
  core.release();
  core.hold();
  window.__workerCalls = (window.__workerCalls ?? 0) + 1;
  for (let k = 0; k < 4; k += 1) core.tool('W', `W-live${window.__workerCalls}.${k}`);
};
const STEPS = Object.fromEntries(Array.from({ length: 24 }, (_, at) => [6 * (at + 1), step]));
const COUNT = 6 * 24 + 12;

const trace = (views) =>
  views.map((view, index) => `${index + 1}: ${describe(view)} composer:${view.composerUsable}`).join('; ');

/** The frames of `views` from the one that leaves `from` on: covered (whole, or its transcript), or W's rows filling the
 *  view; once shown, shown in every frame after. A usable composer is W's own: drawn from W's lane, as its transcript
 *  is (a conversation with no lane in hand draws both for no session, `new-task`). */
function assertEntered(views, label, from = null) {
  const left = from === null ? 0 : views.findIndex((view) => view.session !== from);
  assert.ok(left >= 0, `${label}: the view leaves ${from}`);
  const entered = views.slice(left);
  const shownAt = entered.findIndex((view) => view.session === 'W' && view.shown !== null);
  assert.ok(shownAt >= 0, `${label}: W is shown (${describe(entered.at(-1))})`);
  entered.forEach((view, index) => {
    const frame = `${label}: frame ${left + index + 1}`;
    if (view.composerUsable)
      assert.equal(view.session, 'W', `${frame}: the composer shown is W's own (${describe(view)})`);
    if (index < shownAt) {
      assert.equal(view.shown, null, `${frame}: covered (${describe(view)})`);
      return;
    }
    assert.ok(view.session === 'W' && view.shown !== null, `${frame}: W, shown, stays shown (${describe(view)})`);
    assert.ok(
      view.first.offset <= 0.5,
      `${frame}: the rows fill the view (its first row's top at ${view.first.offset}; ${describe(view)})`
    );
  });
  return left + shownAt;
}

test("a working agent's session opened in a pane: covered, then shown filling the view in one commit, under its own composer", async (t) => {
  const p = await worker(t);
  const frames = paneFrames(
    await p.frames(({ ws }) => ws.open(ws.session('W')), { count: COUNT, at: STEPS, rest: false })
  );
  t.diagnostic(trace(frames.slice(0, 60)));
  const shown = assertEntered(frames, 'pane', 'A');
  t.diagnostic(`W shown in frame ${shown + 1}: ${describe(frames[shown])}`);
  await p.act(() => window.rig.core.release());
});

test("a working agent's session opened in the side dock: covered, then shown filling the view in one commit, under its own composer", async (t) => {
  const p = await worker(t);
  const frames = paneFrames(
    await p.frames((rig) => rig.agentPanel('W'), { count: COUNT, at: STEPS, rest: false }),
    'agent'
  );
  t.diagnostic(trace(frames.slice(0, 60)));
  const shown = assertEntered(frames, 'dock');
  t.diagnostic(`W shown in frame ${shown + 1}: ${describe(frames[shown])}`);
  await p.act(() => window.rig.core.release());
});

// The cover is the entry's: a session shown in this visit that then leaves the store's live set keeps what it showed, rows
// and composer, until a newer frame comes.
for (const [what, drop] of [
  [
    'a lane update with no snapshot',
    ({ store }) => store.apply({ sessionId: 'B', snapshot: null, frameSource: 'live' }),
  ],
  ['the store cleared, as on a reconnect', ({ store }) => store.clear()],
]) {
  test(`a session shown, then dropped from the live set by ${what}: its rows and composer stay shown`, async (t) => {
    const p = await rig(t, { width: 1456, height: 792 });
    await p.act(() => {
      window.rig.core.seed('A', 12);
      window.rig.core.seed('B', 40, { tools: 1 });
      window.rig.ws.open(window.rig.ws.session('A'));
    });
    await p.frames(open('B'), { count: 30 });
    const shown = await one(p);
    assert.ok(shown.session === 'B' && shown.shown !== null && shown.composerUsable, `B is shown (${describe(shown)})`);
    const frames = paneFrames(await p.frames(drop, { count: 30 }));
    for (const [index, view] of frames.entries()) {
      const frame = `frame ${index + 1} after the drop`;
      assert.ok(view.session === 'B' && view.shown !== null, `${frame}: B's rows stay shown (${describe(view)})`);
      assert.deepEqual(view.mounted, shown.mounted, `${frame}: the same rows`);
      assert.ok(view.composerUsable && !view.laneCover, `${frame}: the composer is not covered (${describe(view)})`);
    }
  });
}
