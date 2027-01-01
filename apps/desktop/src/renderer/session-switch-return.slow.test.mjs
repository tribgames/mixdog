import assert from 'node:assert/strict';
import test from 'node:test';
import { paneFrames, seededKeys } from './test-support/session-switch-rig.mjs';
import {
  COLD,
  assertAtEnd,
  assertHandover,
  assertPainted,
  assertRowsOf,
  assertRowsStayPut,
  assertStill,
  describe,
  leftLongSession,
  longKeys,
  one,
  open,
  readAroundAsked,
  rig,
  switchTo,
} from './test-support/session-switch-transcript.mjs';

// ───────────────────────────── a session shown for the first time ─────────────────────────────

test('a session opened from New Task: the draft stays as it was until the session is shown at its end, and nothing moves while older pages arrive', async (t) => {
  const p = await rig(t);
  await p.run(() => window.rig.core.seed('A', 300, { tools: 1 }));
  const draft = await one(p);
  assert.equal(draft.session, 'new-task');
  const frames = await switchTo(p, 'A');
  const arrived = assertHandover(frames, draft, 'A', 'first open');
  assert.ok(arrived >= 2, 'the draft is shown while the session is read');
  const rested = frames.at(-1);
  assert.ok(Math.abs(rested.gap) <= 1, 'it opens on the latest row');
  assert.equal(rested.last.key, 'A:A-r300');
  for (const view of frames.slice(arrived)) assertRowsOf(view, longKeys, 'first open');
  assert.deepEqual([rested.viewport.left, rested.viewport.width], [draft.viewport.left, draft.viewport.width]);
  assert.deepEqual([rested.composer.left, rested.composer.width], [draft.composer.left, draft.composer.width]);
});

// ───────────────────────────── row sizes learned as a session is shown ─────────────────────────────

// ───────────────────────────── a return ─────────────────────────────

test('phone: returning while a reply grows restores the row and offset from the first frame after redelivery', async (t) => {
  const p = await rig(t, { width: 360, height: 800, phone: true });
  await p.act(() => {
    const { core, ws } = window.rig;
    core.seed('A', 300, { tools: 1 });
    core.prompt('A');
    core.stream('A', 'First line. '.repeat(36));
    core.seed('B', 12);
    ws.open(ws.session('A'));
  });
  await p.run(() => window.rig.wheel('pane-1', -3000));
  const left = await one(p);
  assert.ok(left.first && !left.following && left.gap > 0, `reading above the end: ${describe(left)}`);
  await p.act(() => window.rig.ws.open(window.rig.ws.session('B')));
  assert.deepEqual(await p.run(() => window.rig.core.followed()), ['B']);
  await p.run(() => {
    window.rig.core.hold();
    window.rig.core.stream('A', 'More. '.repeat(70));
  });
  const frames = paneFrames(await p.frames(open('A'), { at: { 8: ({ core }) => core.release() } }));
  const arrived = frames.findIndex((view) => view.session === 'A' && view.shown !== null);
  assert.ok(arrived >= 0, 'the session is shown again');
  for (const view of frames.slice(arrived)) {
    assert.equal(view.first?.key, left.first.key, `back on the same row: ${describe(view)}`);
    assert.ok(Math.abs(view.first.offset - left.first.offset) <= 1, `left at ${left.first.offset}: ${describe(view)}`);
    assert.equal(view.following, false, `still reading: ${describe(view)}`);
  }
  for (const view of frames.slice(0, arrived)) assert.equal(view.session, 'A', 'loading A is not a new task');
});

test('phone: a notification opens the latest reply instead of restoring the saved row on delayed redelivery', async (t) => {
  const p = await rig(t, { width: 360, height: 800, phone: true });
  const left = await leftLongSession(p, { scroll: -3000 });
  assert.ok(left.first && !left.following && left.gap > 0, `reading above the end: ${describe(left)}`);
  assert.deepEqual(await p.run(() => window.rig.core.followed()), ['B']);
  await p.run(() => {
    const { core, ws } = window.rig;
    core.seed('A', 40, { tools: 1 });
    core.hold();
    ws.open(ws.session('A'));
    window.dispatchEvent(new CustomEvent('mixdog:notification-jump-latest', { detail: 'A' }));
  });
  const frames = paneFrames(await p.frames(({ core }) => core.release()));
  const arrived = frames.findIndex((view) => view.session === 'A' && view.shown !== null);
  assert.ok(arrived >= 0, 'the notification session is shown');
  assertAtEnd(frames.slice(arrived), 'A:A-r340', 'notification return');
  assert.equal(await readAroundAsked(p, 'A'), false, 'the notification supersedes the saved history read');
});

for (const scroll of [0, -3000]) {
  const place = scroll ? 'read from above' : 'at its end';
  test(`back to a session the pane kept, ${place}: the frame of the switch shows it where its reader was`, async (t) => {
    const p = await rig(t);
    const left = await leftLongSession(p, { scroll });
    assert.equal(left.following, !scroll);
    const frames = paneFrames(await p.frames(open('A'), { count: 12 }));
    assertStill(frames, left, 'kept session');
    for (const view of frames) assertRowsOf(view, longKeys, 'kept session');
    assert.equal(await p.run(() => window.rig.core.resumes('A')), 1, 'a session the pane keeps stays followed');
  });
}

for (const scroll of [0, -3000, -14_000]) {
  const place = scroll ? `read from ${-scroll} px above` : 'at its end';
  test(`a split shown one half at a time, ${place}: the half brought back stands complete from its first frame`, async (t) => {
    const p = await rig(t);
    await p.act(() => {
      const { core, ws } = window.rig;
      core.seed('A', 300, { tools: 1 });
      core.seed('B', 12);
      ws.open(ws.session('A'));
    });
    await p.act(() => window.rig.ws.split(window.rig.ws.session('B')));
    await p.page.setViewport({ width: 700, height: 820 });
    await p.act(() => {});
    if (scroll) await p.run((by) => window.rig.wheel('pane-1', by), scroll);
    const left = (await p.act(() => {})).find((view) => view.pane === 'pane-1');
    assert.equal(left.following, !scroll);
    await p.act(() => window.rig.ws.focus('pane-2'));
    await p.act(() => {
      const { core } = window.rig;
      core.prompt('A');
      core.stream('A', 'Said out of sight. '.repeat(30));
      core.reply('A');
      core.end('A');
    });
    const frames = paneFrames(await p.frames(({ ws }) => ws.focus('pane-1'), { count: 12 }));
    assertPainted(frames, place);
    const rested = frames.at(-1);
    if (scroll) assertStill(frames, left, place);
    else {
      assertStill(frames, rested, place);
      assert.ok(Math.abs(rested.gap) <= 1 && rested.following, describe(rested));
      assert.notEqual(rested.last.key, left.last.key, 'what was said out of sight is there');
    }
  });
}

test('back to a session the pane let go, read from above: the pane shows what it showed until the session is read, then its end, followed', async (t) => {
  const p = await rig(t);
  await leftLongSession(p, { scroll: -3000, after: COLD });
  assert.deepEqual(await p.run(() => window.rig.core.followed().sort()), ['B', 'C', 'D'], 'A is no longer followed');
  const before = await one(p);
  const frames = await switchTo(p, 'A');
  const arrived = assertHandover(frames, before, 'A', 'session let go');
  assert.ok(arrived >= 2, 'the session is read again before it is shown');
  assertAtEnd(frames.slice(arrived), 'A:A-r300', 'session let go');
  for (const view of frames.slice(arrived)) assertRowsOf(view, longKeys, 'session let go');
  assert.ok(!(await readAroundAsked(p, 'A')), 'no read around the place the reader left is asked');
  assert.equal(await p.run(() => window.rig.core.resumes('A')), 2);
});

// ───────────────────────────── what changed while the session was not shown ─────────────────────────────

/** Session S (`turns` turns, short enough to be held whole) shown and at rest, then other sessions opened. */
async function leftSession(p, { turns = 30, scroll = 0, before = null, after = ['B'] } = {}) {
  await p.act((count) => {
    window.rig.core.seed('S', count, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('S'));
  }, turns);
  if (before) await p.act(before);
  if (scroll) await p.run((by) => window.rig.wheel('pane-1', by), scroll);
  const left = await one(p);
  for (const id of after) {
    await p.act((session) => {
      window.rig.core.seed(session, 12);
      window.rig.ws.open(window.rig.ws.session(session));
    }, id);
  }
  return left;
}

for (const after of [['B'], COLD]) {
  const kept = after.length === 1 ? 'kept' : 'let go';
  test(`turns ran while away (session ${kept}), the reader at the end: the first frame of the session is its new end, never the old one`, async (t) => {
    const p = await rig(t);
    const left = await leftSession(p, { after });
    await p.run(() => window.rig.core.seed('S', 3, { tools: 1 }));
    const before = await one(p);
    const frames = await switchTo(p, 'S');
    const arrived = assertHandover(frames, before, 'S', 'new end');
    for (const view of frames.slice(arrived)) {
      assert.equal(view.last.key, 'S:S-r33', 'the newest reply is the last row');
      assert.ok(Math.abs(view.gap) <= 1, `on the end (off by ${view.gap})`);
      assertRowsOf(view, seededKeys('S', 33, { tools: 1 }), 'new end');
    }
    assert.notDeepEqual(frames.at(-1).shown, left.shown);
  });
}

test('turns ran while away (session kept), the reader scrolled up: the rows on screen stand where they were, the new ones below', async (t) => {
  const p = await rig(t);
  const left = await leftSession(p, { scroll: -2500, after: ['B'] });
  await p.run(() => window.rig.core.seed('S', 3, { tools: 1 }));
  const before = await one(p);
  const frames = await switchTo(p, 'S');
  const arrived = assertHandover(frames, before, 'S', 'rows while away', left);
  for (const view of frames.slice(arrived)) assertRowsOf(view, seededKeys('S', 33, { tools: 1 }), 'rows while away');
  assert.ok(frames.at(-1).height > left.height, 'the turns that ran are in the list');
});

test('a reply streaming when the session was left and finished while away: one reply row under the key it streamed with, then its end', async (t) => {
  const p = await rig(t);
  const left = await leftSession(p, {
    before: () => {
      window.rig.core.prompt('S');
      window.rig.core.stream('S', 'The first line of the reply.\nThe second line of it.\n');
    },
  });
  assert.ok(left.busy && left.liveBand, 'the turn was running when the session was left');
  await p.run(() => {
    window.rig.core.stream('S', 'A third line, written while away.\n');
    window.rig.core.reply('S');
    window.rig.core.end('S');
  });
  const before = await one(p);
  const frames = await switchTo(p, 'S');
  assertHandover(frames, before, 'S', 'finished while away');
  const rested = frames.at(-1);
  assert.equal(rested.busy, false);
  assert.equal(rested.liveBand, false, 'no activity band under a finished turn');
  assert.match(rested.mounted.at(-2), /:S:S-r31$/, "the reply keeps its row, the rest of the band's room under it");
  assert.ok(Math.abs(rested.gap) <= 1);
  assertRowsOf(
    rested,
    [...seededKeys('S', 30, { tools: 1 }), 'S:gap:S-u31', 'S:S-u31', 'S:S-r31'],
    'finished while away'
  );
});

for (const kind of ['question', 'approval']) {
  test(`a ${kind} raised while away: it waits on return, and the transcript column is where it was`, async (t) => {
    const p = await rig(t);
    const left = await leftSession(p, { scroll: -2500 });
    await p.run((asked) => {
      window.rig.core.prompt('S');
      window.rig.core.ask('S', asked);
    }, kind);
    const before = await one(p);
    const frames = await switchTo(p, 'S');
    assertPainted(frames, kind);
    const arrived = frames.findIndex((view) => view.session === 'S');
    assertStill(frames.slice(0, arrived), before, `${kind}, before the handover`);
    // A question is brought into view when it arrives (question-card-keys.ts); an approval waits in the dock, which
    // takes its height from the lower edge of the transcript.
    if (kind === 'approval') assertRowsStayPut(frames.slice(arrived), left, kind);
    for (const view of frames.slice(arrived)) {
      assert.deepEqual(view.column, left.column, 'the transcript column does not move');
      assert.deepEqual([view.viewport.left, view.viewport.width], [left.viewport.left, left.viewport.width]);
    }
    assert.ok(await p.run(() => window.rig.store.get('S').toolApproval), 'the lane holds the pending request');
    if (kind === 'question') assert.ok(frames.at(-1).question, 'the question card is shown');
  });
}
