import assert from 'node:assert/strict';
import test from 'node:test';
import { DESKTOP_TRANSCRIPT_TAIL_ITEMS } from '../shared/desktop-transcript-limits.ts';
import { paneFrames, seededKeys } from './test-support/session-switch-rig.mjs';
import {
  COLD,
  assertAtEnd,
  assertHandover,
  assertMountedWithinMargin,
  assertPainted,
  assertRowsOf,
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

// ───────────────────────────── the window ─────────────────────────────

test('scrolling back through a long session: every row of it is reached in order, and the window never holds more than its bound', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('A', 300, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  let held = 0;
  let view = await one(p);
  for (let step = 0; step < 400 && view.first.key !== longKeys[0]; step += 1) {
    [view] = await p.act(() => window.rig.wheel('pane-1', -2400));
    assert.ok(view.shown !== null, `step ${step + 1} paints ${describe(view)}`);
    assertRowsOf(view, longKeys, `step ${step + 1}`);
    held = Math.max(held, await p.run(() => window.rig.laneRows('A')));
  }
  assert.equal(view.first.key, longKeys[0], 'the first row of the session is reached');
  t.diagnostic(`rows held while scrolling back through ${longKeys.length} rows: at most ${held}`);
  assert.ok(held <= 2_048 + 96 + 400, `the window holds ${held} rows`);
});

test('a session followed for a thousand turns: the rows held stay within twice the tail the core gives and the rows around the reader, and the reader going back reaches every row in order', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('A', 12, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  // The core gives a tail of that many records of one row each; past twice that, the tail is read anew.
  const BOUND = 2 * DESKTOP_TRANSCRIPT_TAIL_ITEMS;
  const turns = (n) =>
    p.act((count) => {
      for (let k = 0; k < count; k += 1) window.rig.core.turn('A', { tools: 1 });
    }, n);
  const rows = () => p.run(() => window.rig.laneRows('A'));
  // The reader at the end as turns run, twenty-five between looks.
  let most = 0;
  let total = 12;
  for (; total < 112; total += 25) {
    const [view] = await turns(25);
    assert.ok(
      view.shown !== null && Math.abs(view.gap) <= 1,
      `at the end after ${total + 25} turns (${describe(view)})`
    );
    most = Math.max(most, await rows());
  }
  // A turn a frame, the tail read anew again and again: every frame is the end of the session.
  const turn = ({ core }) => core.turn('A', { tools: 1 });
  const at = Object.fromEntries(Array.from({ length: 60 }, (_, n) => [n + 2, turn]));
  const frames = paneFrames(await p.frames(() => {}, { count: 64, at }));
  total += 60;
  assertPainted(frames, 'across the tail bound');
  for (const view of frames) {
    assert.ok(Math.abs(view.gap) <= 1, `the reader stays at the end (${describe(view)})`);
    assertMountedWithinMargin(view, 'across the tail bound');
  }
  most = Math.max(most, await rows());
  for (; total < 1000; total += 25) {
    await turns(25);
    most = Math.max(most, await rows());
  }
  const keys = seededKeys('A', total, { tools: 1 });
  const rested = await one(p);
  assert.equal(rested.last.key, keys.at(-1));
  assert.ok(Math.abs(rested.gap) <= 1);
  const held = [await rows()];
  assert.ok(keys.length > BOUND + 400, 'the run is longer than the bound');
  assert.ok(most <= BOUND + 400, `at most ${most} rows held of ${keys.length} while following`);
  // The reader goes back: the rows let go are read again from the core.
  let view = rested;
  for (let step = 0; step < 900 && view.first.key !== keys[0]; step += 1) {
    [view] = await p.act(() => window.rig.wheel('pane-1', -3200));
    assert.ok(view.shown !== null, `step ${step + 1} paints ${describe(view)}`);
    assertRowsOf(view, keys, `step ${step + 1}`);
    held.push(await p.run(() => window.rig.laneRows('A')));
  }
  assert.equal(view.first.key, keys[0], 'the first row of the session is reached');
  t.diagnostic(
    `a session of ${keys.length} rows followed as it grew: ${held[0]} rows held at the end, at most ${Math.max(...held)} on the way back`
  );
  assert.ok(Math.max(...held) <= BOUND + 2_048 + 96 + 400, `the window holds ${Math.max(...held)} rows`);
});

test('the window let go under a reader far above the end (the core reads the tail anew): the rows on screen stay, and the next scroll reads around them', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('A', 300, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.act(() => window.rig.openAt('A', 'A-u40'));
  const before = await one(p);
  assert.ok(
    before.shown.some((entry) => entry.startsWith('A:A-u40@')),
    `the record is on screen (${describe(before)})`
  );
  const frames = paneFrames(await p.frames(({ core }) => core.reread('A'), { count: 10 }));
  assertStill(frames, before, 'window let go');
  const [after] = await p.act(() => window.rig.wheel('pane-1', -300));
  assert.ok(after.shown !== null);
  assertRowsOf(after, longKeys, 'after the next scroll');
  assert.ok(await p.run(() => window.rig.laneRows('A') > 200), 'the rows around the reader are held again');
});

// ───────────────────────────── a record opened from outside ─────────────────────────────

test('a search hit in old history of a kept session, opened from another: the pane shows what it showed until the hit is read and shown', async (t) => {
  const p = await rig(t);
  const kept = await leftLongSession(p);
  const away = await one(p);
  await p.run(() => window.rig.core.hold());
  const READ = 9;
  const frames = paneFrames(
    await p.frames(({ openAt }) => openAt('A', 'A-u40'), {
      count: 16,
      at: { [READ]: ({ core }) => core.release() },
      rest: false,
    })
  );
  const [rested] = await p.act(() => window.rig.core.release());
  const all = [...frames, rested];
  t.diagnostic(
    all
      .slice(0, READ + 2)
      .map((view, index) => `frame ${index + 1}: ${describe(view)} composer:${view.composerUsable}`)
      .join('; ')
  );
  assert.ok(await readAroundAsked(p, 'A'), 'the read around the hit was asked');
  const arrived = all.findIndex((view) => view.session === 'A' && view.shown !== null);
  assert.ok(arrived >= READ - 1, `A is shown once the hit is read (frame ${arrived + 1})`);
  // Read before the spinner's delay: no frame is covered, B stays as it was.
  assertStill(all.slice(0, arrived), away, 'until the hit is shown');
  assertPainted(all.slice(arrived), 'kept session at a hit');
  assert.notDeepEqual(all.at(-1).shown, kept.shown, 'A is shown at the hit, not where it was kept');
  for (const view of all.slice(arrived)) {
    assert.equal(view.session, 'A');
    assert.ok(
      view.shown.some((entry) => entry.startsWith('A:A-u40@')),
      `the hit is on screen (${describe(view)})`
    );
  }
});

/** Session A opened from session B at the hit `A-u40` while the core holds its answers: A is followed in frame 3, which
 *  sends the read around the hit, and `ending` runs in frame 6 with that read out. `before` runs before the switch.
 *  Returns the view before the switch and every frame after it, the last one at rest. */
async function hitEndedBy(p, ending, before = () => {}) {
  await p.act(() => {
    window.rig.core.seed('A', 300, { tools: 1 });
    window.rig.core.seed('B', 12);
    window.rig.ws.open(window.rig.ws.session('B'));
  });
  await p.run(before);
  const away = await one(p);
  await p.run(() => window.rig.core.hold());
  const followed = ({ core }) => {
    core.release();
    core.hold();
  };
  const frames = paneFrames(
    await p.frames(({ openAt }) => openAt('A', 'A-u40'), { count: 16, at: { 3: followed, 6: ending }, rest: false })
  );
  assert.ok(await readAroundAsked(p, 'A'), 'the read around the hit was asked');
  const [rested] = await p.act(() => {});
  return { away, all: [...frames, rested] };
}

test('a search hit whose read around it is out when the connection drops: the outgoing view goes in that frame, and the session is shown at its end, followed', async (t) => {
  const p = await rig(t);
  const { away, all } = await hitEndedBy(p, ({ core }) => core.cut());
  const arrived = assertHandover(all, away, 'A', 'connection lost under a hit');
  assert.ok(arrived >= 5 && arrived <= 8, `the hold ends with the read (frame ${arrived + 1})`);
  assertAtEnd(all.slice(arrived), 'A:A-r300', 'connection lost under a hit');
});

test('a reader on a record the history no longer holds: the return is to the end, not to a pane that waits', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('A', 300, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.act(() => window.rig.openAt('A', 'A-u40'));
  const at = await one(p);
  for (const id of COLD) {
    await p.act((session) => {
      window.rig.core.seed(session, 12);
      window.rig.ws.open(window.rig.ws.session(session));
    }, id);
  }
  // Every record around the reader is gone.
  await p.run((keys) => {
    for (const key of keys) window.rig.core.forget('A', key);
  }, Array.from({ length: 120 }, (_, n) => [`A-u${n + 1}`, `A-t${n + 1}.0`, `A-r${n + 1}`]).flat());
  assert.ok(at.shown.length > 0);
  const away = await one(p);
  const frames = await switchTo(p, 'A');
  assertHandover(frames, away, 'A', 'record gone');
  assert.ok(Math.abs(frames.at(-1).gap) <= 1, 'the reader is at the end');
  assert.equal(frames.at(-1).last.key, 'A:A-r300');
});

// ───────────────────────────── a return ending each way ─────────────────────────────

// ───────────────────────────── reads that arrive late ─────────────────────────────

test('a read of the session answered after its window is shown (its newest rows, no window): a reader in old history keeps its rows', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('A', 300, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.act(() => window.rig.openAt('A', 'A-u40'));
  const before = await one(p);
  const frames = paneFrames(await p.frames(({ core }) => core.read('A'), { count: 10 }));
  assertStill(frames, before, 'late read');
  assert.ok(await p.run(() => window.rig.store.get('A').transcriptPositioned), 'the lane still shows the window');
});

// ───────────────────────────── a switch during a switch ─────────────────────────────

test('A to B and back to A before B answers: B is covered under its composer, then A is shown where it was', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('A', 300, { tools: 1 });
    window.rig.core.seed('B', 40);
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.run(() => window.rig.wheel('pane-1', -3000));
  const left = await one(p);
  await p.run(() => window.rig.core.hold());
  const frames = paneFrames(
    await p.frames(open('B'), {
      count: 14,
      at: { 2: open('A'), 5: ({ core }) => core.release(), 8: ({ core }) => core.release() },
      rest: false,
    })
  );
  const [rested] = await p.act(() => window.rig.core.release());
  const all = [...frames, rested];
  const arrived = assertHandover(all, left, 'A', 'there and back', left);
  assert.ok(arrived <= 2, `A is shown in the frame it is opened again (frame ${arrived + 1})`);
});

test('four sessions, two of them read from above, switched between every few frames: each frame shows one of them where its reader left it while the pane keeps it, and at its end, followed, once the pane enters it anew', async (t) => {
  const p = await rig(t);
  const ids = ['A', 'B', 'C', 'D'];
  const left = {};
  await p.run(() => {
    window.rig.core.seed('A', 300, { tools: 1 });
    for (const id of ['B', 'C', 'D']) window.rig.core.seed(id, 40, { tools: 1 });
  });
  for (const id of ids) {
    await p.act((session) => window.rig.ws.open(window.rig.ws.session(session)), id);
    if (id === 'A' || id === 'C') await p.run(() => window.rig.wheel('pane-1', -2200));
    left[id] = await one(p);
  }
  // C, read from above, is kept and shown again three times; A, read from above and let go, is entered anew twice.
  const order = ['C', 'A', 'B', 'C', 'D', 'A', 'C'];
  // What each open gives the session it shows: the pane keeps the session shown and the two shown before it mounted
  // (leftLongSession), and those show their reader's place; any other is entered anew and from then on is at its end.
  let kept = ['D', 'C', 'B'];
  const rule = { A: 'place', B: 'place', C: 'place', D: 'place' };
  const rules = order.map((id) => {
    if (!kept.includes(id)) rule[id] = 'end';
    kept = [id, ...kept.filter((other) => other !== id)].slice(0, 3);
    return { ...rule };
  });
  // The k-th open runs in frame 4k + 1, before that frame is sampled.
  const at = Object.fromEntries(order.slice(1).map((id, index) => [(index + 1) * 4 + 1, open(id)]));
  const frames = paneFrames(await p.frames(open(order[0]), { count: order.length * 4 + 6, at }));
  assertPainted(frames, 'quick switches');
  frames.forEach((view, index) => {
    const given = rules[Math.min(Math.floor(index / 4), order.length - 1)][view.session];
    if (given === 'place') {
      assert.deepEqual(view.shown, left[view.session].shown, `frame ${index + 1}, kept: its place (${describe(view)})`);
    } else {
      assert.ok(view.following && Math.abs(view.gap) <= 1, `frame ${index + 1}, entered: its end (${describe(view)})`);
    }
  });
  assert.ok(
    frames.some((view) => view.session === 'C' && !view.following),
    'C, kept, is shown at its place off the end'
  );
  assert.equal(frames.at(-1).session, 'C');
});
