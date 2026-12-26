import assert from 'node:assert/strict';
import test from 'node:test';
import { paneFrames } from './test-support/session-switch-rig.mjs';
import { assertStill, describe, rig } from './test-support/session-switch-transcript.mjs';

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

test('a cold session with a message held for the turn end shows its transcript above the full queue from reveal', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    const { core, ws } = window.rig;
    core.seed('A', 10);
    core.prompt('B');
    core.threads.get('B').queued = [{ id: 'later', text: 'Review next', priority: 'later', mode: 'prompt' }];
    ws.open(ws.session('A'));
  });
  await p.run(() => document.fonts.ready);
  const frames = await switchFrames(p, open('B'));
  const shown = frames.filter((view) => view.session === 'B' && view.shown !== null);
  const queue = await p.run(() => document.querySelector('[data-queue-id="later"]')?.getBoundingClientRect().height);
  assert.ok(queue > 0, 'the queue is in view');
  assert.ok(shown.length, 'B is shown');
  assert.deepEqual([...new Set(shown.map((view) => view.dock))], [shown.at(-1).dock], 'no dock movement after reveal');
  assertStill(shown, shown.at(-1), 'cold B with a queued message');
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
    const long = shown.mounted
      .map((entry) => entry.slice(entry.indexOf(':') + 1))
      .filter((key) => /-r[789]$/.test(key));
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
  assert.ok(
    view.session === 'L' && view.shown?.some((entry) => entry.startsWith('L:L-u40@')),
    `L is shown at the record (${describe(view)})`
  );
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

/** The ways the core gives the tail anew, from its newest records alone, by the harness call. */
const ANEW = {
  'a tail read again': 'reread',
  'a snapshot in place of the frames a slow reader is behind on': 'resync',
};
/** The tail given anew while every page asked of the core waits. */
const givenAnew = (way) => new Function('rig', `rig.watch('A:A-r101'); rig.core.hold(); rig.core.${way}('A');`);
for (const phone of [true, false])
  for (const [label, way] of Object.entries(ANEW))
    test(`${phone ? 'phone' : 'desktop'}: ${label}, folded into one tool group, keeps the filled view while history returns`, async (t) => {
      const p = await rig(t, phone ? { width: 360, height: 800, phone: true } : {});
      const [before] = await p.act(() => {
        const { core, ws } = window.rig;
        core.seed('A', 100, { tools: 1 });
        core.prompt('A');
        for (let i = 0; i < 60; i++) core.tool('A', `read-${i}`);
        ws.open(ws.session('A'));
      });
      assert.ok(before.first.offset <= 0, 'the conversation fills the pane');
      // While the turn is at work in the group its header holds the working line, and says what the group holds once a text
      // follows it.
      const lastGroup = () =>
        p.run(() => {
          const header = [...document.querySelectorAll('.tool-activity-header')].at(-1);
          return {
            title: header.querySelector('.tool-activity-title')?.textContent ?? null,
            line: header.querySelector('.live-activity-status') !== null,
          };
        });
      const atWork = { title: null, line: true };
      assert.deepEqual(await lastGroup(), atWork);
      const held = paneFrames(await p.frames(givenAnew(way), { count: 18, rest: false }));
      assert.ok(await p.run(() => window.rig.core.pendingCount() > 0), 'the page above the group is in flight');
      assert.deepEqual(await lastGroup(), atWork, 'the turn is still at work in the group');
      const landed = paneFrames(await p.frames(({ core }) => core.release()));
      assertStill([...held, ...landed], before, `${label} with no new messages`);

      const live = paneFrames(
        await p.frames(givenAnew(way), {
          count: 18,
          rest: false,
          at: { 5: ({ core }) => core.stream('A', 'Here') },
        })
      );
      assert.ok(await p.run(() => window.rig.core.pendingCount() > 0), 'history is still held');
      assert.deepEqual(
        await lastGroup(),
        { title: 'Read 60 files', line: false },
        'the group keeps the calls the page holds'
      );
      assert.ok(
        live.every((view) => view.shown && view.first.offset <= 0),
        'history still fills the pane'
      );
      assert.ok(
        live.some((view) => 'A:A-r101' in view.offsets && view.watched?.includes('H')),
        'the new reply shows'
      );
      await p.act(() => window.rig.core.release());
    });

const LAST_CALL = {
  finished: { output: 'the whole file' },
  failed: { output: 'Error: no such file', error: true },
  'still running': null,
};
for (const [state, answer] of Object.entries(LAST_CALL))
  test(`a snapshot that begins on the last call of a group, ${state} by then, shows the group as the page above will`, async (t) => {
    const p = await rig(t);
    await p.act(() => {
      const { core, ws } = window.rig;
      window.localStorage.setItem('mixdog.desktop.tool-activity-expansion.v1', 'all');
      window.dispatchEvent(new CustomEvent('mixdog:tool-activity-expansion'));
      core.seed('A', 100, { tools: 1 });
      core.prompt('A');
      ws.open(ws.session('A'));
    });
    await p.act(() => {
      for (let i = 0; i < 5; i++) window.rig.core.started('A', `c${i}`);
    });
    await p.act(() => {
      for (let i = 0; i < 5; i++) window.rig.core.started('A', `c${i}`, { input: { path: `src/${i}.ts` } });
    });
    const group = () =>
      p.run(() => ({
        title: [...document.querySelectorAll('.tool-activity-title')].at(-1).textContent,
        calls: [...[...document.querySelectorAll('.tool-activity')].at(-1).querySelectorAll('.tool-activity-item')].map(
          (row) => [row.className, row.textContent]
        ),
      }));
    const running = await group();
    assert.deepEqual([running.title, running.calls.length], ['Read 5 files', 5]);
    await p.act((last) => {
      const { core } = window.rig;
      core.hold();
      core.resync('A', () => {
        for (let i = 0; i < 5; i++) {
          core.commit('A', [`c${i}`], () => ({ path: `src/${i}.ts` }));
          if (i < 4) core.answered('A', `c${i}`);
          else if (last) core.answered('A', 'c4', last);
        }
        // Behind it a reply, and records that draw nothing: the snapshot holds the newest 32.
        for (let i = 0; i < 30; i++) core.tool('A', `todo-${i}`, { name: 'todo', input: {} });
        core.reply('A', { body: 'The files are read.' });
      });
    }, answer);
    assert.ok(await p.run(() => window.rig.core.pendingCount() > 0), 'the page above the snapshot is in flight');
    const waiting = await group();
    await p.act(() => window.rig.core.release());
    const landed = await group();
    assert.equal(waiting.title, landed.title);
    assert.deepEqual(waiting.calls.slice(0, 4), running.calls.slice(0, 4), 'the calls above as they were shown last');
    assert.deepEqual(waiting.calls.slice(4), landed.calls.slice(4), 'the last call as the snapshot has it');
  });

test('phone: a long live table opens at its parsed position without waiting for the stream to end', async (t) => {
  const p = await rig(t, { width: 360, height: 800, phone: true });
  const frames = paneFrames(
    await p.frames(
      ({ core, ws }) => {
        core.seed('Z', 100);
        core.prompt('Z');
        const row = '| service/route.ts | A pending stream preview wraps here and differs from the table. |\n';
        core.stream('Z', `| Path | Reason |\n|---|---|\n${row.repeat(132)}`);
        core.holdParses();
        ws.open(ws.session('Z'));
      },
      { count: 32, at: { 18: ({ core }) => core.releaseParses() } }
    )
  );
  const seen = assertStillAfterReveal(t, frames, 'Z', 'restored live table');
  const first = frames[seen.revealed - 1];
  assert.equal(first.busy, true);
  assert.equal(first.first.key, 'Z:Z-r101');
  assert.ok(!first.pending.includes(first.first.key), 'the raw table is never presented');
  assert.ok(await p.run(() => Boolean(document.querySelector('.message.streaming table'))));
});

test('a session kept with its sizes: shown in the first frame, and no row of it moves', async (t) => {
  const p = await docked(t);
  await p.act(() => window.rig.ws.open(window.rig.ws.session('A')));
  await p.act(() => window.rig.ws.open(window.rig.ws.session('B')));
  const seen = assertStillAfterReveal(t, await switchFrames(p, open('A')), 'A', 'warm A');
  assert.equal(seen.revealed, 1, 'a warm session is shown in the frame of the switch');
});

test('a cold session: the pane shows what it showed while the lane is read, and past 400 ms it is covered whole with the indicator, no composer but its own drawn', async (t) => {
  const p = await docked(t);
  await p.act(() => window.rig.ws.open(window.rig.ws.session('A')));
  const [left] = await p.act(() => {});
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
  const quiet = frames.filter((view) => view.time - start < 380);
  assert.ok(quiet.length > 0, 'frames before 400 ms');
  // No blank, draft or covered frame: A's rows stay as they were.
  assertStill(quiet, left, 'before 400 ms');
  const late = frames.filter((view) => view.time - start >= 520);
  assert.ok(late.length > 0, 'frames past 520 ms');
  late.forEach((view) => {
    const label = seen[frames.indexOf(view)];
    // Until B's state is read, its covered conversation names no session yet.
    assert.equal(view.session, 'new-task', `B's conversation is put up (${label})`);
    assert.ok(view.laneCover && !view.composerUsable, `covered whole, no draft composer drawn for B (${label})`);
    assert.ok(view.indicator > 0, `the indicator shows once the wait is long (${label})`);
  });
});

test('a saved tool summary split across history pages opens at full width without rolling its counts', async (t) => {
  const p = await rig(t);
  const result = await p.run(async () => {
    const { core, ws, settle } = window.rig;
    core.seed('A', 6);
    core.prompt('B');
    core.tool('B', 'skill', { name: 'Skill', input: { name: 'mixdog-tests' } });
    for (let i = 0; i < 40; i++) core.tool('B', `read-${i}`);
    core.reply('B');
    core.end('B');
    ws.open(ws.session('A'));
    await settle();
    const selector = '.transcript[data-session-key="B"] .tool-activity-title';
    const animations = [];
    document.addEventListener('animationstart', (event) => {
      if (event.target.closest(selector)) animations.push(event.animationName);
    });
    ws.open(ws.session('B'));
    await settle();
    const title = document.querySelector(selector);
    return {
      label: title.textContent,
      animations,
      visible: title.checkVisibility({ opacityProperty: true, visibilityProperty: true }),
    };
  });
  assert.ok(result.visible);
  assert.match(result.label, /mixdog-tests.*40/);
  assert.deepEqual(result.animations, [], 'restored tools must not push the summary to the right');
});

test('a short conversation starts at the top on both first open and return, even when its tools span pages', async (t) => {
  const p = await rig(t);
  const { ordinary, first, back } = await p.run(async () => {
    const { core, ws, settle } = window.rig;
    core.turn('short', { tools: 1 });
    core.turn('paged', { tools: 40 });
    async function top(id) {
      ws.open(ws.session(id));
      await settle();
      const port = document.querySelector(`.transcript[data-session-key="${id}"]`);
      const prompt = port.querySelector('.message.user');
      return prompt.getBoundingClientRect().top - port.getBoundingClientRect().top;
    }
    const ordinary = await top('short');
    const first = await top('paged');
    await top('short');
    return { ordinary, first, back: await top('paged') };
  });
  assert.equal(first, ordinary, 'loading older tools must not push a short conversation to the bottom');
  assert.equal(back, ordinary, 'returning keeps the same top inset');
});

test('with the session panel on: cold and retained switches into a tool-heavy session keep every row still from reveal', async (t) => {
  const p = await docked(t);
  await p.act(() => {
    window.rig.panelShown(true);
    window.rig.core.seed('P', 30, { tools: 4, rich: true });
    window.rig.core.sessionChanges('P', 180);
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  assertStillAfterReveal(t, await switchFrames(p, open('P')), 'P', 'panel-on cold P');
  await p.act(() => window.rig.ws.open(window.rig.ws.session('B')));
  const warm = assertStillAfterReveal(t, await switchFrames(p, open('P')), 'P', 'panel-on warm P');
  assert.equal(warm.revealed, 1, 'warm panel-on session still reveals in frame 1');
});

for (const [how, before, after] of [
  ['shown', false, true],
  ['hidden', true, false],
]) {
  test(`a session whose rows were measured before the session panel was ${how}: from the frame it is shown, no row of it moves`, async (t) => {
    const p = await docked(t);
    await p.act((panelOn) => {
      window.rig.panelShown(panelOn);
      window.rig.core.seed('W', 30, { tools: 3, rich: true });
      window.rig.ws.open(window.rig.ws.session('W'));
    }, before);
    await p.act(() => window.rig.ws.open(window.rig.ws.session('B')));
    await p.act((panelOn) => window.rig.panelShown(panelOn), after);
    assertStillAfterReveal(t, await switchFrames(p, open('W')), 'W', `W after panel ${how}`);
  });
}
