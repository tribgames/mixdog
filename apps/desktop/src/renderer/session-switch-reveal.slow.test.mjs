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

test('a cold session whose replies are parsed only after it is shown: no row of it moves as they land', async (t) => {
  const p = await docked(t);
  await p.act(() => {
    window.rig.core.seed('D', 30, { tools: 1, long: true });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.run(() => {
    window.rig.reclaim();
    window.rig.core.holdParses();
  });
  const act = `(rig) => rig.ws.open(rig.ws.session('D'))`;
  await p.run(() => window.rig.core.hold());
  const step = ({ core }) => {
    core.release();
    core.hold();
  };
  const at = {
    ...Object.fromEntries([3, 6, 9, 12, 15, 18].map((frame) => [frame, step])),
    40: ({ core }) => core.releaseParses(),
  };
  const frames = paneFrames(
    await p.frames(new Function('rig', `return (${act})(rig)`), { count: COUNT, at, rest: false })
  );
  await p.act(() => window.rig.core.release());
  const seen = assertStillAfterReveal(t, frames, 'D', 'D, parsed late');
  assert.ok(seen.revealed < 40, `D is shown before its replies are parsed (frame ${seen.revealed})`);
});

test('a cold session ending in three replies of 20k units: shown with the ones in view parsed by its entry, those mounted around them left to the worker, and no row moves', async (t) => {
  const p = await docked(t);
  await p.act(() => {
    const block =
      '**A heading line** with words that wrap across the column.\n\n- one item with `code`\n- another item\n\n```ts\nconst answer: number = 42;\n```\n\n';
    const body = (n) => `Reply ${n}: ${block.repeat(Math.ceil(20_000 / block.length))}`.slice(0, 20_000);
    // E and F hold the same replies: F's entry finds them parsed, E's parses them.
    for (const id of ['E', 'F']) {
      window.rig.core.seed(id, 6, { tools: 1 });
      for (let n = 0; n < 3; n += 1) {
        window.rig.core.prompt(id);
        window.rig.core.reply(id, { body: body(n) });
        window.rig.core.end(id);
      }
    }
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.run(() => {
    window.rig.reclaim();
    // The worker answers no parse: what is parsed is parsed by the entry's commit.
    window.rig.core.holdParses();
    window.longTasks = [];
    new PerformanceObserver((list) => {
      for (const entry of list.getEntries()) window.longTasks.push(Math.round(entry.duration));
    }).observe({ type: 'longtask' });
  });
  const entered = async (id) => {
    await p.run(() => {
      window.longTasks.length = 0;
    });
    const frames = await switchFrames(p, open(id));
    const seen = assertStillAfterReveal(t, frames, id, `${id}, three 20k replies`);
    // The frame that shows the session: its replies of 20k units in view, and those mounted around them.
    const shown = frames[seen.revealed - 1];
    const inView = new Set(shown.shown.map((entry) => entry.split('@')[0]));
    const pending = new Set(shown.pending);
    const long = shown.mounted.map((entry) => entry.slice(entry.indexOf(':') + 1)).filter((key) => /-r[789]$/.test(key));
    const near = long.filter((key) => inView.has(key));
    const around = long.filter((key) => !inView.has(key));
    const tasks = await p.run(() => [...window.longTasks]);
    const gaps = frames.slice(1, seen.revealed).map((view, at) => Math.round(view.time - frames[at].time));
    t.diagnostic(
      `${id}: replies of 20k units in view ${near.join(' ')} (${near.filter((key) => pending.has(key)).length} pending), around ${around.join(' ')} (${around.filter((key) => pending.has(key)).length} pending); frame gaps to the reveal ${gaps.join(', ')} ms; long tasks ${JSON.stringify(tasks)}`
    );
    return { near, around, pending };
  };
  const cold = await entered('E');
  assert.ok(cold.near.length > 0, 'a 20k reply is in view');
  assert.deepEqual(
    cold.near.filter((key) => cold.pending.has(key)),
    [],
    'no reply in view waits for the worker'
  );
  assert.ok(cold.around.length > 0, 'a 20k reply is mounted out of view');
  assert.deepEqual(
    cold.around.filter((key) => !cold.pending.has(key)),
    [],
    'the entry parses none of the replies mounted out of view'
  );
  await entered('F');
  await p.run(() => window.rig.core.releaseParses());
});

test('a session kept mounted, opened again at a record by a jump: its entry parses the replies around the record, none of its end', async (t) => {
  const p = await docked(t);
  await p.act(() => {
    window.rig.core.seed('L', 300, { long: true });
    window.rig.ws.open(window.rig.ws.session('L'));
  });
  await p.act(() => window.rig.ws.open(window.rig.ws.session('A')));
  // No reply parsed is kept, and the worker answers none: a reply parsed is parsed on the page.
  await p.run(() => {
    window.rig.reclaim();
    window.rig.core.holdParses();
  });
  await p.run(() => window.rig.openAt('L', 'L-u40'));
  const view = await p.run(async () => {
    const started = performance.now();
    for (;;) {
      const [pane] = window.rig.view();
      if ((pane.session === 'L' && pane.shown !== null) || performance.now() - started > 4_000) return pane;
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
  });
  t.diagnostic(`L: ${describe(view)}; mounted ${view.mounted.join(' ')}; pending ${view.pending.join(' ')}`);
  assert.ok(view.session === 'L' && view.shown?.some((entry) => entry.startsWith('L:L-u40@')), `L is shown at the record (${describe(view)})`);
  const inView = view.shown.map((entry) => entry.split('@')[0]);
  assert.deepEqual(
    inView.filter((key) => view.pending.includes(key)),
    [],
    'the replies in view are parsed'
  );
  assert.equal(await p.run(() => window.rig.replyParsed('L', 'L-r300')), false, "the end's reply is not parsed");
  await p.run(() => window.rig.core.releaseParses());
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
  t.diagnostic(`${above} rows above the view wait for their parse; the reader's row ${reading.first.key}@${reading.first.offset}`);
  assert.ok(above > 0, 'a reply above the view waits for its parse');
  const frames = paneFrames(await p.frames(({ core }) => core.releaseParses(), { count: 24 }));
  for (const [index, view] of frames.entries()) {
    const label = `frame ${index + 1}: ${describe(view)}`;
    assert.equal(view.first.key, reading.first.key, `${label}: the reader's row`);
    assert.ok(Math.abs(view.first.offset - reading.first.offset) < 0.5, `${label}: at ${view.first.offset}`);
  }
});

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

test('a cold session is covered whole while its lane is read: no composer but its own is drawn from the first frame of the switch, and the indicator shows once the wait passes 400 ms', async (t) => {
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
      `frame ${index + 1} at ${Math.round(view.time - start)}ms: ${view.session} cover:${view.cover} lane:${view.laneCover} composer:${view.composerUsable} indicator:${view.indicator}`
  );
  t.diagnostic(seen.filter((_, index) => index < 2 || index % 8 === 0).join('; '));
  frames.forEach((view, index) => {
    // Until B's state is read, its covered transcript names no session yet; the pane prepares nothing else.
    assert.ok(view.session === 'B' || (view.cover && view.session === 'new-task'), `the pane shows B (${seen[index]})`);
    assert.equal(view.preparing, null, `no conversation is laid out behind it (${seen[index]})`);
    assert.equal(view.cover, true, `B's transcript is covered (${seen[index]})`);
    // A composer drawn before B's lane is read is a draft's: the conversation is covered whole instead.
    if (view.session !== 'B') {
      assert.ok(view.laneCover && !view.composerUsable, `no draft composer is drawn for B (${seen[index]})`);
    }
  });
  const quiet = frames.filter((view) => view.time - start < 380);
  assert.ok(quiet.length > 0 && quiet.every((view) => view.indicator === 0), 'no indicator before 400 ms');
  const late = frames.filter((view) => view.time - start >= 520);
  assert.ok(late.length > 0 && late.every((view) => view.indicator > 0), 'the indicator shows once the wait is long');
});
