import assert from 'node:assert/strict';
import test from 'node:test';
import { paneFrames } from './test-support/session-switch-rig.mjs';
import { describe, rig } from './test-support/session-switch-transcript.mjs';

// A conversation the pane switches to is shown once its viewport is ready: laid out at its final width, its reader
// placed, no row size or anchor still to correct. From the first frame that shows it, no row of it moves: a cold
// session, one whose rows were measured at another width (the side dock opened or closed since), one entered while
// the side dock opens, one whose reply is streaming. A session kept with its sizes is shown in the first frame.

const COUNT = 120;
const open = (id) => `(rig) => rig.ws.open(rig.ws.session('${id}'))`;

/** The frames of `act`, the core answering each request three frames after the one before, as switching panes ask. */
async function switchFrames(p, act) {
  await p.run(() => window.rig.core.hold());
  const step = ({ core }) => {
    core.release();
    core.hold();
  };
  const at = Object.fromEntries([3, 6, 9, 12, 15, 18].map((frame) => [frame, step]));
  const frames = paneFrames(
    await p.frames(new Function('rig', `return (${act})(rig)`), { count: COUNT, at, rest: false })
  );
  await p.act(() => window.rig.core.release());
  return frames;
}

/** The first frame (1-based) that shows `to`, and every move of its rows or its column after it. */
function afterReveal(frames, to) {
  const index = frames.findIndex((view) => view.session === to && view.shown !== null);
  if (index < 0) return { revealed: 0, moves: [], last: describe(frames.at(-1)) };
  const first = frames[index];
  const offsets = new Map(first.shown.map((entry) => entry.split('@')));
  const moves = [];
  frames.slice(index + 1).forEach((view, at) => {
    const frame = index + at + 2;
    if (view.session !== to || view.shown === null) {
      moves.push(`frame ${frame}: ${describe(view)}`);
      return;
    }
    if (view.column?.width !== first.column?.width)
      moves.push(`frame ${frame}: column ${first.column?.width}→${view.column?.width}`);
    for (const [key, offset] of view.shown.map((entry) => entry.split('@'))) {
      if (offsets.has(key) && offsets.get(key) !== offset)
        moves.push(`frame ${frame}: ${key} ${offsets.get(key)}→${offset}`);
    }
  });
  return { revealed: index + 1, moves, last: describe(frames.at(-1)) };
}

function assertStillAfterReveal(t, frames, to, label) {
  const seen = afterReveal(frames, to);
  t.diagnostic(
    `${label}: revealed in frame ${seen.revealed} of ${frames.length}; ${seen.moves.length} moves after it${seen.moves.length ? `: ${seen.moves.slice(0, 6).join('; ')}` : ''}`
  );
  assert.ok(seen.revealed > 0, `${label}: ${to} is shown (last frame: ${seen.last})`);
  assert.deepEqual(seen.moves, [], `${label}: no row moves after the reveal`);
  return seen;
}

async function docked(t) {
  const p = await rig(t, { width: 1456, height: 792 });
  await p.act(() => {
    window.rig.panelShown(false);
    window.rig.dock();
    for (const id of ['A', 'B', 'C']) {
      window.rig.core.seed(id, 30, { tools: 1, rich: true });
      // Read into the island's Files segment and the dock's changes once the session is shown.
      window.rig.core.sessionChanges(id, 243);
    }
  });
  return p;
}

test('a cold session: from the frame it is shown, no row of it moves', async (t) => {
  const p = await docked(t);
  await p.act(() => window.rig.ws.open(window.rig.ws.session('A')));
  assertStillAfterReveal(t, await switchFrames(p, open('B')), 'B', 'cold B');
});

for (const [how, before, after] of [
  ['opened', false, true],
  ['closed', true, false],
]) {
  test(`a session whose rows were measured before the side dock ${how}: from the frame it is shown, no row of it moves`, async (t) => {
    const p = await docked(t);
    await p.act((dockOpen) => {
      window.rig.openDock(dockOpen);
      window.rig.ws.open(window.rig.ws.session('A'));
    }, before);
    await p.act(() => window.rig.ws.open(window.rig.ws.session('B')));
    await p.act((dockOpen) => window.rig.openDock(dockOpen), after);
    assertStillAfterReveal(t, await switchFrames(p, open('A')), 'A', `A after the dock ${how}`);
  });
}

test('a session entered while the side dock opens: from the frame it is shown, no row of it moves', async (t) => {
  const p = await docked(t);
  await p.act(() => window.rig.ws.open(window.rig.ws.session('A')));
  const act = `(rig) => { rig.ws.open(rig.ws.session('C')); rig.openDock(true); }`;
  assertStillAfterReveal(t, await switchFrames(p, act), 'C', 'C with the dock opening');
});

test('a session whose reply is streaming: shown while it streams, and no row of it moves', async (t) => {
  const p = await docked(t);
  await p.act(() => {
    window.rig.core.prompt('C');
    window.rig.core.stream('C', 'Reading the files the change touches.\nThe chart colours come from the theme.\n');
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  const frames = await switchFrames(p, open('C'));
  const seen = assertStillAfterReveal(t, frames, 'C', 'streaming C');
  assert.equal(frames[seen.revealed - 1].busy, true, 'the reply still streams when the session is shown');
});

test('a session kept with its sizes: shown in the first frame, and no row of it moves', async (t) => {
  const p = await docked(t);
  await p.act(() => window.rig.ws.open(window.rig.ws.session('A')));
  await p.act(() => window.rig.ws.open(window.rig.ws.session('B')));
  const seen = assertStillAfterReveal(t, await switchFrames(p, open('A')), 'A', 'warm A');
  assert.equal(seen.revealed, 1, 'a warm session is shown in the frame of the switch');
});

test('a cold session covers its transcript only: its composer takes input from the first frame of the switch, and the indicator shows once the wait passes 160 ms', async (t) => {
  const p = await docked(t);
  await p.act(() => window.rig.ws.open(window.rig.ws.session('A')));
  // The core answers nothing while the frames are taken: B stays unread.
  await p.run(() => window.rig.core.hold());
  const frames = paneFrames(
    await p.frames(new Function('rig', `return (${open('B')})(rig)`), { count: 160, rest: false })
  );
  await p.act(() => window.rig.core.release());
  const start = frames[0].time;
  const seen = frames.map(
    (view, index) =>
      `frame ${index + 1} at ${Math.round(view.time - start)}ms: ${view.session} cover:${view.cover} composer:${view.composerUsable} indicator:${view.indicator}`
  );
  t.diagnostic(seen.filter((_, index) => index < 2 || index % 8 === 0).join('; '));
  frames.forEach((view, index) => {
    // Until B's state is read, its covered transcript names no session yet; the pane prepares nothing else.
    assert.ok(view.session === 'B' || (view.cover && view.session === 'new-task'), `the pane shows B (${seen[index]})`);
    assert.equal(view.preparing, null, `no conversation is laid out behind it (${seen[index]})`);
    assert.equal(view.cover, true, `B's transcript is covered (${seen[index]})`);
    assert.equal(view.composerUsable, true, `B's composer takes input (${seen[index]})`);
  });
  const quiet = frames.filter((view) => view.time - start < 150);
  assert.ok(quiet.length > 0 && quiet.every((view) => view.indicator === 0), 'no indicator before 160 ms');
  const late = frames.filter((view) => view.time - start >= 400);
  assert.ok(late.length > 0 && late.every((view) => view.indicator > 0), 'the indicator shows once the wait is long');
});
