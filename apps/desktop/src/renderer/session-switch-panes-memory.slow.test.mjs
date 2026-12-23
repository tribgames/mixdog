import assert from 'node:assert/strict';
import test from 'node:test';
import { paneFrames } from './test-support/session-switch-rig.mjs';
import {
  COLD,
  assertAtEnd,
  assertCovered,
  assertHandover,
  assertMountedWithinMargin,
  assertPainted,
  assertStill,
  describe,
  one,
  open,
  rig,
  switchTo,
} from './test-support/session-switch-transcript.mjs';

// ───────────────────────────── split panes ─────────────────────────────

test('two panes on one session, each read from a place of its own, both let go: each comes back to the end, followed, and neither moves the other', async (t) => {
  const p = await rig(t);
  await p.act((others) => {
    window.rig.core.seed('A', 300, { tools: 1 });
    for (const id of others) window.rig.core.seed(id, 12);
    window.rig.ws.open(window.rig.ws.session('A'));
  }, COLD);
  await p.act(() => window.rig.ws.split(window.rig.ws.session('A')));
  await p.run(() => window.rig.wheel('pane-1', -2000));
  await p.run(() => window.rig.wheel('pane-2', -5200));
  const panes = await p.act(() => {});
  const left = Object.fromEntries(panes.map((view) => [view.pane, view]));
  assert.notDeepEqual(left['pane-1'].shown, left['pane-2'].shown, 'the two panes read different rows');
  // Both panes leave the session, far enough that neither keeps it; then each comes back.
  for (const id of COLD) {
    await p.act((session) => {
      window.rig.ws.open(window.rig.ws.session(session), 'pane-1');
      window.rig.ws.open(window.rig.ws.session(session), 'pane-2');
    }, id);
  }
  assert.ok(!(await p.run(() => window.rig.core.followed())).includes('A'), 'no pane keeps the session');
  const first = await p.frames(({ ws }) => ws.open(ws.session('A'), 'pane-2'), { count: 14 });
  const second = await p.frames(({ ws }) => ws.open(ws.session('A'), 'pane-1'), { count: 14 });
  assertPainted(paneFrames(first, 'pane-2'), 'the pane that returned first');
  const returned = paneFrames(first, 'pane-2').at(-1);
  assertAtEnd([returned], 'A:A-r300', 'the pane that returned first');
  assertPainted(paneFrames(second, 'pane-1'), 'the pane that returned second');
  assertAtEnd([paneFrames(second, 'pane-1').at(-1)], 'A:A-r300', 'the pane that returned second');
  assertStill(paneFrames(second, 'pane-2'), returned, 'the other pane, meanwhile');
});

test('two panes on one session: switching one away and back moves nothing in the other, and the thread stays followed', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('A', 300, { tools: 1 });
    window.rig.core.seed('B', 40);
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.act(() => window.rig.ws.split(window.rig.ws.session('A')));
  await p.run(() => window.rig.wheel('pane-1', -2000));
  const panes = await p.act(() => {});
  const [first, second] = ['pane-1', 'pane-2'].map((pane) => panes.find((view) => view.pane === pane));
  const away = await p.frames(({ ws }) => ws.open(ws.session('B'), 'pane-2'), { count: 12 });
  assertStill(paneFrames(away, 'pane-1'), first, 'the other pane');
  const back = await p.frames(({ ws }) => ws.open(ws.session('A'), 'pane-2'), { count: 12 });
  assertStill(paneFrames(back, 'pane-1'), first, 'the other pane');
  // The pane shows the session it leaves until the one it returns to is laid out, then that one as it left it.
  const returned = assertHandover(
    paneFrames(back, 'pane-2'),
    paneFrames(away, 'pane-2').at(-1),
    'A',
    'the pane that returned',
    second
  );
  assert.ok(returned <= 1, `the pane that returned shows A by frame 2 (frame ${returned + 1})`);
  assert.equal(await p.run(() => window.rig.core.resumes('A')), 1, 'a session a pane still shows is not followed anew');
});

test('a pane narrowed by a split beside it, its reader in old history: the row at the top of the view keeps its place in every frame', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('A', 300, { tools: 1 });
    window.rig.core.seed('B', 12);
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.run(() => window.rig.wheel('pane-1', -3000));
  const before = await one(p);
  const frames = paneFrames(await p.frames(({ ws }) => ws.split(ws.session('B')), { count: 12 }));
  assertPainted(frames, 'narrowed');
  assert.ok(frames.at(-1).viewport.width < before.viewport.width, 'the pane is narrower');
  // The row crossing the top re-wraps at the new width: the line the reader was on keeps its place, so the row's own
  // top moves by what re-wrapped above that line, once, in the frame of the split.
  frames.forEach((view, index) => {
    assert.equal(view.first.key, before.first.key, `frame ${index + 1}: the row at the top (${describe(view)})`);
    assert.ok(view.first.offset <= 0, `frame ${index + 1}: the row still crosses the top (${describe(view)})`);
    assert.equal(view.first.offset, frames[0].first.offset, `frame ${index + 1}: its offset (${describe(view)})`);
  });
});

test('two panes on different sessions: a switch in one moves nothing in the other', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    for (const id of ['A', 'B', 'C']) window.rig.core.seed(id, 40, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.act(() => window.rig.ws.split(window.rig.ws.session('B')));
  await p.run(() => window.rig.wheel('pane-1', -1500));
  const panes = await p.act(() => {});
  const [first, second] = ['pane-1', 'pane-2'].map((pane) => panes.find((view) => view.pane === pane));
  const frames = await p.frames(({ ws }) => ws.open(ws.session('C'), 'pane-2'), { count: 14 });
  assertStill(paneFrames(frames, 'pane-1'), first, 'the other pane');
  assertHandover(paneFrames(frames, 'pane-2'), second, 'C', 'the pane that switched');
});

// ───────────────────────────── memory ─────────────────────────────

test('a session followed while turns run: every frame mounts the rows in view and the margin, however long it grows', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('A', 300, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  const turn = ({ core }) => core.turn('A', { tools: 2 });
  const tool = ({ core }) => {
    core.prompt('A');
    core.tool('A', `A-live-${core.threads.get('A').turn}`, { done: false });
  };
  const close = ({ core }) => {
    core.tool('A', `A-live-${core.threads.get('A').turn}`);
    core.reply('A');
    core.end('A');
  };
  const at = {};
  for (let frame = 2; frame <= 90; frame += 1) at[frame] = frame % 6 === 2 ? tool : frame % 6 === 4 ? close : turn;
  const frames = paneFrames(await p.frames(() => {}, { count: 92, at }));
  assertPainted(frames, 'followed');
  // The list keeps a window it already mounted while that reaches no farther from the view than what it mounts, a viewport
  // and three quarters, and what rows may grow by, one and a quarter or 600px (transcript-flow-virtualizer.ts
  // `computeWindow`).
  const rest = frames.at(-1);
  const { height } = rest.viewport;
  const bound = Math.max(height * 2.5, 1600, height * 1.75 + Math.max(height * 1.25, 600));
  assert.ok(rest.reach <= bound, `at rest a mounted row lies ${rest.reach}px from the view (bound ${bound}px)`);
  const most = Math.max(...frames.map((view) => view.mounted.length));
  t.diagnostic(
    `a session followed over ${frames.length} frames of running turns: at most ${most} rows mounted, ${Math.max(...frames.map((view) => view.shown.length))} in view`
  );
  frames.forEach((view, index) => {
    assertMountedWithinMargin(view, `frame ${index + 1}`);
    assert.ok(Math.abs(view.gap) <= 1, `frame ${index + 1} is ${view.gap}px from the end`);
  });
});

test('a session followed from its first turn through forty turns of streamed text and tool rounds: the rows mounted do not grow with the turns', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('A', 1);
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  // One step of a turn per frame: the prompt, two rounds of streamed text stored and two tool calls run, the reply
  // streamed and stored, the end.
  const step = ({ core }) => {
    const t = core.threads.get('A');
    window.__step = (window.__step ?? 0) + 1;
    const s = window.__step % 14;
    const round = s < 6 ? 0 : 1;
    const call = (k) => `A-c${t.turn}.${round}.${k}`;
    if (s === 1) core.prompt('A');
    else if (s === 2 || s === 7) core.stream('A', 'Reading the files the change touches. ');
    else if (s === 3 || s === 8) core.reply('A', { storedId: `A-m${t.turn}.${round}` });
    else if (s === 4 || s === 9) for (const k of [0, 1]) core.tool('A', call(k), { done: false });
    else if (s === 5 || s === 10) for (const k of [0, 1]) core.tool('A', call(k));
    else if (s === 11 || s === 12) core.stream('A', 'The change is in place and its tests pass. ');
    else if (s === 13) core.reply('A');
    else if (s === 0) core.end('A');
  };
  const count = 40 * 14 + 2;
  const at = Object.fromEntries(Array.from({ length: count - 2 }, (_, n) => [n + 2, step]));
  const frames = paneFrames(await p.frames(() => {}, { count, at }));
  assertPainted(frames, 'followed from the start');
  const mounted = frames.map((view) => view.mounted.length);
  const all = await p.run(() => document.querySelectorAll('.transcript-virtual-row').length);
  t.diagnostic(
    `forty turns followed: ${Math.max(...mounted)} rows mounted at most, ${mounted.at(-1)} at rest (${all} in the document), ${frames.at(-1).shown.length} in view`
  );
  frames.forEach((view, index) => {
    assertMountedWithinMargin(view, `frame ${index + 1}`);
  });
  assert.equal(all, mounted.at(-1), 'no row is mounted outside the list shown');
});

test('what is held: a long session by the window around its reader, many sessions by the conversations the panes keep', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('A', 3000, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  const atEnd = await p.run(() => window.rig.memory());
  await p.run(() => window.rig.wheel('pane-1', -4000));
  const reading = await p.run(() => window.rig.memory());
  t.diagnostic(
    `a session of 11,999 rows: ${atEnd.windowRows.A} rows held at its end, ${reading.windowRows.A} read from above; ${reading.mountedRows} rows mounted`
  );
  assert.ok(atEnd.windowRows.A <= 400, `${atEnd.windowRows.A} rows at the end`);
  assert.ok(reading.windowRows.A <= 2_048 + 96 + 400, `${reading.windowRows.A} rows read from above`);
  assert.ok(reading.mountedRows <= 120, `${reading.mountedRows} rows mounted`);
  // Forty sessions shown in turn, each left read from above.
  for (let n = 0; n < 40; n += 1) {
    await p.act((id) => {
      window.rig.core.seed(id, 120, { tools: 1 });
      window.rig.ws.open(window.rig.ws.session(id));
    }, `M${n}`);
    await p.run(() => window.rig.wheel('pane-1', -1500));
  }
  const many = await p.run(() => window.rig.memory());
  await p.run(() => window.rig.store.sweepHidden());
  const swept = await p.run(() => window.rig.memory());
  t.diagnostic(
    `41 sessions shown in turn: ${many.followed.length} followed (${Object.values(many.windowRows).reduce((a, b) => a + b, 0)} rows), ` +
      `${many.conversations} conversations and ${many.mountedRows} rows mounted, sizes of ${many.measuredRows.rows} rows in ${many.measuredRows.sessions} sessions, ` +
      `${many.places} places; rows of sessions not shown: ${many.hiddenRows} before a sweep, ${swept.hiddenRows} after (${swept.hiddenBytes} bytes estimated)`
  );
  assert.equal(many.followed.length, 3, 'the session shown and the two before it');
  assert.equal(many.conversations, 3);
  assert.ok(many.mountedRows <= 120);
  assert.equal(many.places, 41, 'one place per tab read from above');
  assert.ok(many.measuredRows.sessions <= 16);
  assert.ok(
    swept.hiddenRows <= (swept.lanes - 3) * 512,
    `${swept.hiddenRows} rows of ${swept.lanes - 3} sessions not shown`
  );
  // The first session comes back at its end.
  const before = await one(p);
  const frames = await switchTo(p, 'A');
  const arrived = assertHandover(frames, before, 'A', 'after forty sessions');
  assertAtEnd(frames.slice(arrived), 'A:A-r3000', 'after forty sessions');
});

test('a cold return after forty sessions whose rows parse late, a minute and more on every clock: the session shown stays, and the return is shown at its end as its rows land, kept at its end as they parse', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('A', 300, { tools: 1, long: true });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.run(() => window.rig.wheel('pane-1', -4000));
  for (let n = 0; n < 40; n += 1) {
    await p.act((id) => {
      window.rig.core.seed(id, 12);
      window.rig.ws.open(window.rig.ws.session(id));
    }, `M${n}`);
  }
  // No parsed reply is kept, and none is parsed until the rig says so.
  await p.run(() => {
    window.rig.reclaim();
    window.rig.core.holdParses();
    window.rig.core.hold();
  });
  const before = await one(p);
  const step = ({ core }) => {
    core.release();
    core.hold();
  };
  const later = ({ advance }) => advance(90_000);
  let heldAt = 0;
  const frames = paneFrames(
    await p.frames(open('A'), {
      count: 34,
      rest: false,
      at: {
        3: step,
        6: step,
        9: step,
        12: step,
        14: later,
        17: later,
        20: later,
        23: ({ core }) => (window.heldAt = core.heldParses()),
        24: ({ core }) => core.releaseParses(),
      },
    })
  );
  heldAt = await p.run(() => window.heldAt);
  const [rested] = await p.act(() => window.rig.core.release());
  assert.ok(heldAt > 0, 'replies of the return were waiting to be parsed');
  const all = [...frames, rested];
  const arrived = all.findIndex((view) => view.session === 'A' && view.shown !== null);
  // Its rows are shown as they land: those its entry mounts are parsed in that commit, the worker's parses wait for the
  // rig and move nothing on screen when they land.
  assert.ok(
    arrived >= 0 && arrived < 24,
    `the return is shown without waiting for the worker's parses (frame ${arrived + 1}, ${heldAt} parses held)`
  );
  const covered = all.findIndex((view) => view.shown === null);
  const left = covered >= 0 && covered < arrived ? covered : arrived;
  assertStill(all.slice(0, left), before, 'after forty sessions, parsed late, before the handover');
  for (const view of all.slice(left, arrived)) assertCovered(view, 'after forty sessions, parsed late');
  assertStill(all.slice(arrived), all.at(-1), 'after forty sessions, parsed late, from the handover on');
  assertAtEnd(all.slice(arrived), 'A:A-r300', 'after forty sessions, parsed late');
});

/** Session A shown in two panes, pane-1 read from `scroll` above its end, then `leave` run on it; pane-2 follows a run
 *  of `turns` turns. What the core holds for the window: before the run, and the most during it. */
async function followedBesideAReader(p, { scroll, leave, turns = 700 }) {
  await p.act(() => {
    window.rig.core.seed('A', 300, { tools: 1 });
    window.rig.core.seed('B', 12);
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.act(() => window.rig.ws.split(window.rig.ws.session('A')));
  await p.run((by) => window.rig.wheel('pane-1', by), scroll);
  const panes = await p.act(() => {});
  const reader = panes.find((view) => view.pane === 'pane-1');
  if (leave) await p.act(leave);
  const held = () => p.run(() => window.rig.core.windowRows('A'));
  const start = await held();
  let most = start;
  const views = [];
  for (let done = 0; done < turns; done += 20) {
    const now = await p.act(() => {
      for (let k = 0; k < 20; k += 1) window.rig.core.turn('A', { tools: 1 });
    });
    views.push(now);
    most = Math.max(most, await held());
  }
  return { reader, start, most, end: await held(), views, rows: turns * 4 };
}

for (const [how, leave] of [
  ['shows another session', () => window.rig.ws.open(window.rig.ws.session('B'), 'pane-1')],
  ['closes the session', () => window.rig.ws.close(window.rig.ws.session('A'), 'pane-1')],
]) {
  test(`a pane that read above the end and then ${how}: the pane that follows a long run holds a bounded window`, async (t) => {
    const p = await rig(t);
    const { start, most, end, rows } = await followedBesideAReader(p, { scroll: -2600, leave });
    t.diagnostic(`${rows} rows stored while followed: ${start} rows held before, at most ${most} during, ${end} after`);
    assert.ok(start + rows > 2_048 + 800, 'the run is longer than the bound');
    assert.ok(most <= 2_048 + 400, `at most ${most} rows held: nothing is kept for a reader that left`);
    assert.ok(Math.max(most, end) < start + rows, 'the tail was read anew');
  });
}

test('a pane that sits a screen above the end and does not move, beside one that follows a long run: the window is bounded and its rows stay put', async (t) => {
  const p = await rig(t);
  const { reader, start, most, end, views, rows } = await followedBesideAReader(p, { scroll: -700 });
  t.diagnostic(`${rows} rows stored while followed: ${start} rows held before, at most ${most} during, ${end} after`);
  assert.ok(most <= 2_048 + 800, `at most ${most} rows held: the tail and the rows around the reader who stands still`);
  assert.ok(Math.max(most, end) < start + rows, 'the tail was read anew under the reader who stands still');
  for (const [n, panes] of views.entries()) {
    const still = panes.find((view) => view.pane === 'pane-1');
    assert.deepEqual(
      still.shown,
      reader.shown,
      `after ${(n + 1) * 20} turns the standing reader's rows are where they were`
    );
    const following = panes.find((view) => view.pane === 'pane-2');
    assert.ok(Math.abs(following.gap) <= 1, 'the other pane is at the end');
  }
});
