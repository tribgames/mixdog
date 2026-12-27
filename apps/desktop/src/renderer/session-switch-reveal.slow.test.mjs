import assert from 'node:assert/strict';
import test from 'node:test';
import { paneFrames } from './test-support/session-switch-rig.mjs';
import { describe, rig } from './test-support/session-switch-transcript.mjs';

// A conversation the pane switches to is shown once its rows are mounted and its reader placed, whatever is still to
// arrive (a reply's parse, the dock's segments, a page above). From the first frame that shows it, no row of it moves
// but by its anchor: a reader on the end stays on the end, its rows following the dock's top when the dock grows or
// shrinks under them, by exactly that much. A cold session, one whose rows were measured at another width (the side
// dock opened or closed since), one entered while the side dock opens, one whose reply is streaming. A session kept
// with its sizes is shown in the first frame.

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

/** The first frame (1-based) that shows `to`, and every move of its rows or its column after it. A row of a reader on
 *  the end that moves with the dock's top, by as much as the top moved since the reveal, is where its anchor puts it.
 *  The reader's anchor (the last row in view of a reader on the end, else the first) stays in view, within half a px. */
function afterReveal(frames, to) {
  const index = frames.findIndex((view) => view.session === to && view.shown !== null);
  if (index < 0) return { revealed: 0, moves: [], last: describe(frames.at(-1)) };
  const first = frames[index];
  const anchor = first.following ? first.last.key : first.first.key;
  const moves = [];
  frames.slice(index + 1).forEach((view, at) => {
    const frame = index + at + 2;
    if (view.session !== to || view.shown === null) {
      moves.push(`frame ${frame}: ${describe(view)}`);
      return;
    }
    if (view.column?.width !== first.column?.width)
      moves.push(`frame ${frame}: column ${first.column?.width}→${view.column?.width}`);
    const docked = first.following && view.following && first.dock !== null && view.dock !== null;
    const shift = docked ? view.dock - first.dock : 0;
    if (!(anchor in view.offsets)) moves.push(`frame ${frame}: the anchor ${anchor} left the view (${describe(view)})`);
    for (const [key, offset] of Object.entries(view.offsets)) {
      if (key in first.offsets && Math.abs(first.offsets[key] + shift - offset) > 0.5)
        moves.push(`frame ${frame}: ${key} ${first.offsets[key]}→${offset} (dock ${first.dock}→${view.dock})`);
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
  const p = await rig(t, { width: 1456, height: 792, virtualTime: true });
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

test("a reader off the end: replies above the view parsed late leave the reader's row where it stands", async (t) => {
  const p = await docked(t);
  await p.act(() => {
    window.rig.core.seed('G', 60, { tools: 1, long: true });
    window.rig.ws.open(window.rig.ws.session('G'));
  });
  // No reply parsed is kept and none is parsed off the page: the rows the reader's scroll mounts wait for the worker.
  await p.run(() => {
    window.rig.reclaim();
    window.rig.core.holdParses();
  });
  await p.run(() => window.rig.wheel('pane-1', -2500));
  const [reading] = await p.act(() => {});
  assert.equal(reading.following, false, 'the reader is off the end');
  const above = await p.run(() => {
    const view = document.querySelector('.pane-cell .transcript').getBoundingClientRect();
    return [...document.querySelectorAll('.pane-cell .transcript-virtual-row')].filter(
      (row) => row.getBoundingClientRect().bottom <= view.top && row.querySelector('[data-transcript-pending]')
    ).length;
  });
  t.diagnostic(
    `${above} rows above the view wait for their parse; the reader's row ${reading.first.key}@${reading.first.offset}`
  );
  assert.ok(above > 0, 'a reply above the view waits for its parse');
  const frames = paneFrames(await p.frames(({ core }) => core.releaseParses(), { count: 24 }));
  for (const [index, view] of frames.entries()) {
    const label = `frame ${index + 1}: ${describe(view)}`;
    assert.equal(view.first.key, reading.first.key, `${label}: the reader's row`);
    assert.ok(Math.abs(view.first.offset - reading.first.offset) < 0.5, `${label}: at ${view.first.offset}`);
  }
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
