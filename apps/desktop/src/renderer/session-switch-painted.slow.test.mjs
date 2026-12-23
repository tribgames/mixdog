import assert from 'node:assert/strict';
import test from 'node:test';
import { paneFrames } from './test-support/session-switch-rig.mjs';
import { describe, rig } from './test-support/session-switch-transcript.mjs';

// What a pane paints while it switches from one conversation to another, read from the frames Chrome composites (a
// screencast), not from one host the harness picks: each session's rows are painted one flat colour, so a frame tells
// whose rows it shows. A frame shows the conversation the pane leaves exactly as it was, or the one it switches to
// exactly as it comes to rest, or — only once the switch outlasts the spinner's delay — the loading state of the one it
// switches to, with nothing of the other. Never two conversations at once (under a skin every plate is a veil), and
// never a frame of the incoming one that is not yet where it stays. The DOM frames add what every rAF lays out: at
// most one conversation host is drawn in a pane.

const FROM = [255, 0, 0];
const TO = [0, 0, 255];
const rgb = ([r, g, b]) => `rgb(${r}, ${g}, ${b})`;
/** The spinner's delay (18-surface-states.css): before it a switch shows no loading state. */
const BOUND_MS = 400;
/** The frames a switch may take past the one its last transcript read is answered in. The core answers by frames, and how
 *  long those take is the machine's: how soon a session is shown is counted in them, never in ms. */
const SLACK_FRAMES = 1;
// A colour run smaller than this is anti-aliasing at a glyph's edge, not a row.
const STRAY = 60;
// The share of a region that may differ from its frame and still be that frame (a caret, a scrollbar's fade).
const SAME = 0.002;

async function docked(t, { skin = false } = {}) {
  const p = await rig(t, { width: 1456, height: 792 });
  await p.act(
    (tint) => {
      window.rig.panelShown(false);
      window.rig.dock();
      if (tint) window.rig.skin(tint);
    },
    skin ? '#20232b' : ''
  );
  return p;
}

/** The pane switched from session `from` to session `to` by `act` (code run in the switch's first frame), the core's
 *  answers given by `at` (by frame) and the rest held until `heldFor` ms into the switch (frames come at the display's
 *  rate, so a count of them is no duration), then left to rest: what each composited frame shows, and what each rAF
 *  lays out. */
async function paintedSwitch(p, { from, to, act, at = {}, count = 40, held = true, heldFor = 0 }) {
  // The screencast can start on the last uncoloured frame if the stylesheet has only reached the DOM.
  await p.act((colours) => window.rig.paintRows(colours), { [from]: rgb(FROM), [to]: rgb(TO) });
  const before = await p.run(() => window.rig.boxes());
  if (held) await p.run(() => window.rig.core.hold());
  const { result, shots } = await p.cast(async () => {
    const frames = paneFrames(
      await p.frames(new Function('rig', `window.switchedAt = rig.wallNow(); (${act})(rig);`), {
        count,
        at,
        rest: false,
      })
    );
    await p.run(
      (ms) =>
        new Promise((resolve) => {
          const look = () => (window.rig.wallNow() - window.switchedAt >= ms ? resolve() : requestAnimationFrame(look));
          look();
        }),
      heldFor
    );
    await p.act(() => window.rig.core.release());
    // One more composited frame of the rest, whatever the screencast dropped.
    await p.run(() => new Promise((resolve) => setTimeout(resolve, 200)));
    return { frames, switchedAt: await p.run(() => window.switchedAt) };
  });
  const after = await p.run(() => window.rig.boxes());
  const { frames, switchedAt } = result;
  const left = shots.findLastIndex((shot) => shot.at < switchedAt);
  assert.ok(left >= 0, 'a frame was painted before the switch');
  const read = await p.pixels(shots, {
    area: before.slot,
    colours: { from: FROM, to: TO },
    compare: { from: { frame: left, box: before.transcript }, to: { frame: shots.length - 1, box: after.transcript } },
  });
  const counts = read.map(
    (frame, index) => `${index}@${Math.round(shots[index].at - switchedAt)}:${frame.from}/${frame.to}`
  );
  assert.ok(read[left].from > 1000, `the rows of ${from} are painted before the switch (${counts.join(' ')})`);
  assert.ok(read.at(-1).to > 1000, `the rows of ${to} are painted at rest (${read.at(-1).to} px)`);
  const painted = read.slice(left).map((frame, index) => {
    const ms = Math.round(shots[left + index].at - switchedAt);
    const shows = frame.from > STRAY ? from : frame.to > STRAY ? to : 'loading';
    const problems = [];
    if (frame.from > STRAY && frame.to > STRAY) problems.push(`${from} and ${to} at once`);
    if (frame.from > STRAY && frame.differs.from > SAME)
      problems.push(`${from} not as it was (${(frame.differs.from * 100).toFixed(1)}% differs)`);
    const unrested = frame.to > STRAY && frame.differs.to > SAME;
    const notes = unrested
      ? [...problems, `${to} not where it rests (${(frame.differs.to * 100).toFixed(1)}% differs)`]
      : problems;
    return { ms, shows, problems, unrested, label: `${ms}ms ${shows}${notes.length ? `: ${notes.join(', ')}` : ''}` };
  });
  return { frames, painted };
}

/** Every composited frame from the switch on shows one conversation as described above; a loading frame only past the
 *  spinner's delay, which slow frames can take any switch past. `settles`: the incoming one changes after it is shown (a
 *  dock band opening under it), so its frames are not compared with the one it rests at. */
function assertPaintedOne(t, painted, label, { settles = false } = {}) {
  t.diagnostic(`${label}: ${painted.map((frame) => frame.label).join('; ')}`);
  for (const frame of painted) {
    assert.deepEqual(frame.problems, [], `${label}: the frame painted at ${frame.label}`);
    if (!settles) assert.equal(frame.unrested, false, `${label}: the frame painted at ${frame.label}`);
    if (frame.shows === 'loading') assert.ok(frame.ms >= BOUND_MS - 20, `${label}: a loading frame at ${frame.label}`);
  }
}

/** Every rAF draws at most one conversation host in the pane. */
function assertDrawnOne(frames, label) {
  for (const [index, view] of frames.entries())
    assert.ok(view.drawn.length <= 1, `${label}: frame ${index + 1} draws ${view.drawn.join(' and ')}`);
}

/** The first rAF that shows `to`'s rows, and the moves after it of its rows, its dock and its composer. */
function movesAfterShown(frames, to) {
  const index = frames.findIndex((view) => view.session === to && view.shown !== null);
  if (index < 0) return { shown: 0, moves: [`${to} is never shown (${describe(frames.at(-1))})`] };
  const first = frames[index];
  const moves = [];
  for (const [at, view] of frames.slice(index + 1).entries()) {
    const frame = index + at + 2;
    if (view.session !== to || view.shown === null) {
      moves.push(`frame ${frame}: ${describe(view)}`);
      continue;
    }
    if (view.dock !== first.dock) moves.push(`frame ${frame}: the dock ${first.dock}→${view.dock}`);
    if (view.composer?.top !== first.composer?.top)
      moves.push(`frame ${frame}: the composer ${first.composer?.top}→${view.composer?.top}`);
    for (const [key, offset] of Object.entries(view.offsets))
      if (key in first.offsets && Math.abs(first.offsets[key] - offset) > 0.5)
        moves.push(`frame ${frame}: ${key} ${first.offsets[key]}→${offset}`);
  }
  return { shown: index + 1, moves };
}

const step = ({ core }) => {
  core.release();
  core.hold();
};
const steps = (...at) => Object.fromEntries(at.map((frame) => [frame, step]));

test('under a skin, a session read past the spinner’s delay: A as it was, then its loading state with nothing of A, then B at rest', async (t) => {
  const p = await docked(t, { skin: true });
  await p.act(() => {
    for (const id of ['A', 'B']) window.rig.core.seed(id, 30, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  // The core answers nothing while the frames are taken, nor until well past the delay: B's lane is read past it.
  const { frames, painted } = await paintedSwitch(p, {
    from: 'A',
    to: 'B',
    act: (rig) => rig.ws.open(rig.ws.session('B')),
    count: 60,
    heldFor: BOUND_MS + 300,
  });
  assertDrawnOne(frames, 'B read late');
  assertPaintedOne(t, painted, 'B read late');
  assert.ok(
    painted.some((frame) => frame.shows === 'loading'),
    'past the delay the loading state is painted'
  );
});

test('a session whose tail does not fill the pane: A as it was until B is shown filling it, at rest, in the frame after the page above is answered', async (t) => {
  const p = await docked(t);
  await p.act(() => {
    window.rig.core.seed('A', 30, { tools: 1 });
    window.rig.core.seed('B', 20, { tools: 1 });
    // Waits fill most of the tail: the rows it draws are the last turn's; the page above brings the rest.
    for (let n = 0; n < 30; n += 1)
      window.rig.core.tool('B', `B-wait${n}`, { name: 'task', input: { action: 'wait' } });
    window.rig.core.turn('B');
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  const { frames, painted } = await paintedSwitch(p, {
    from: 'A',
    to: 'B',
    act: (rig) => rig.ws.open(rig.ws.session('B')),
    at: { 3: step, 12: ({ core }) => core.release() },
    count: 30,
  });
  assertDrawnOne(frames, 'B filled from above');
  assertPaintedOne(t, painted, 'B filled from above');
  const seen = movesAfterShown(frames, 'B');
  assert.deepEqual(seen.moves, [], `B from the frame it is shown (${seen.shown})`);
  assert.ok(seen.shown <= 12 + SLACK_FRAMES, `shown in frame ${seen.shown}, the page above answered in frame 12`);
});

// The dock's reads of the core (the session's changes, its Git state, its branch) are no part of the entry: the session
// is shown once its own transcript rests, and a band whose read answers later opens under it, its end kept in view over
// the dock. Here they answer well after the lane's steps.
const ANSWER_FRAME = 30;

/** The first rAF that shows `to`'s rows, and the moves after it of its reading position (its last row, and how far that
 *  row's bottom is above the dock) and its composer: a dock band opening under a reader at the end moves the rows with
 *  the dock, never the end it reads. */
function endMovesAfterShown(frames, to) {
  const index = frames.findIndex((view) => view.session === to && view.shown !== null);
  if (index < 0) return { shown: 0, moves: [`${to} is never shown (${describe(frames.at(-1))})`] };
  const above = (view) => Math.round((view.dock - (view.last?.bottom ?? 0)) * 10) / 10;
  const first = frames[index];
  const moves = [];
  for (const [at, view] of frames.slice(index + 1).entries()) {
    const frame = index + at + 2;
    if (view.session !== to || view.shown === null) moves.push(`frame ${frame}: ${describe(view)}`);
    else if (view.last?.key !== first.last?.key)
      moves.push(`frame ${frame}: the last row ${first.last?.key}→${view.last?.key}`);
    else if (above(view) !== above(first))
      moves.push(`frame ${frame}: the end ${above(first)}→${above(view)} above the dock`);
    else if (view.composer?.top !== first.composer?.top)
      moves.push(`frame ${frame}: the composer ${first.composer?.top}→${view.composer?.top}`);
  }
  return { shown: index + 1, moves };
}

test('a cold session with rich rows, its dock reads answered well after its rows: shown before they answer, and the band opening then keeps its end in view', async (t) => {
  const p = await docked(t);
  await p.act(() => {
    for (const id of ['A', 'B']) {
      window.rig.core.seed(id, 30, { tools: 1, rich: true });
      window.rig.core.sessionChanges(id, 243);
    }
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.run(() => window.rig.core.holdReviews());
  t.after(() => p.run(() => window.rig.core.answerReviews()).catch(() => {}));
  const { frames, painted } = await paintedSwitch(p, {
    from: 'A',
    to: 'B',
    act: (rig) => rig.ws.open(rig.ws.session('B')),
    at: { ...steps(3, 6, 9, 12, 15, 18), [ANSWER_FRAME]: ({ core }) => core.answerReviews() },
    count: 60,
  });
  assertDrawnOne(frames, 'cold B');
  assertPaintedOne(t, painted, 'cold B', { settles: true });
  const seen = endMovesAfterShown(frames, 'B');
  t.diagnostic(`cold B: shown in frame ${seen.shown}, its dock reads answered in frame ${ANSWER_FRAME}`);
  assert.ok(seen.shown > 0 && seen.shown < ANSWER_FRAME, `B does not wait for its dock reads (frame ${seen.shown})`);
  assert.ok(frames.at(-1).dock < frames[seen.shown - 1].dock, 'the band opened once its read answered');
  assert.deepEqual(seen.moves, [], 'the end B reads stays in view over the dock in every frame');
});

/** The island segments the drawn conversation host shows. */
const islandShown = (p) =>
  p.run(() =>
    [...document.querySelectorAll('.pane-cell .conversation')]
      .filter((host) => host.checkVisibility({ opacityProperty: true, visibilityProperty: true }))
      .flatMap((host) => [
        ...host.querySelectorAll('.composer-island-slot .composer-island-seg, .composer-island-slot .turn-review-bar'),
      ])
      .map((segment) => segment.className)
  );

// From a session with no island (and no island height remembered for any session) to a cold one whose Files read is
// still out: B is shown once its rows rest, whatever that read answers later. Changes listed: the band opens under B,
// its end kept in view over the dock. None: no band, nothing moves, and B reads in the same height as A.
for (const [what, listed] of [
  ['lists the session changes', true],
  ['lists none', false],
]) {
  test(`a cold session whose Files read ${what} after it is shown, opened from one with no island: its end stays in view, no composer moving`, async (t) => {
    const p = await docked(t);
    await p.act((changes) => {
      for (const id of ['A', 'B']) window.rig.core.seed(id, 30, { tools: 1, rich: true });
      if (changes) window.rig.core.sessionChanges('B', 243);
      window.rig.ws.open(window.rig.ws.session('A'));
    }, listed);
    const [fromA] = await p.act(() => {});
    assert.deepEqual(await islandShown(p), [], 'A shows no island');
    await p.run(() => window.rig.core.holdReviews());
    t.after(() => p.run(() => window.rig.core.answerReviews()).catch(() => {}));
    const { frames, painted } = await paintedSwitch(p, {
      from: 'A',
      to: 'B',
      act: (rig) => rig.ws.open(rig.ws.session('B')),
      at: { 6: ({ core }) => core.answerReviews() },
      count: 40,
      held: false,
    });
    assertDrawnOne(frames, `B ${what}`);
    assertPaintedOne(t, painted, `B ${what}`, { settles: listed });
    const seen = listed ? endMovesAfterShown(frames, 'B') : movesAfterShown(frames, 'B');
    const island = await islandShown(p);
    const rest = frames.at(-1);
    t.diagnostic(
      `B ${what}: shown in frame ${seen.shown}, its Files read answered in frame 6; the island shows ${island.join(', ') || 'nothing'}; reading area ${fromA.viewport.height}→${rest.viewport.height}`
    );
    assert.ok(seen.shown > 0 && seen.shown < 6, `B does not wait for its Files read (frame ${seen.shown})`);
    assert.deepEqual(seen.moves, [], 'the end B reads stays in view, the composer where it is');
    assert.equal(island.length > 0, listed, 'the dock shows what the read listed');
    if (!listed) {
      assert.equal(rest.viewport.height, fromA.viewport.height, 'no blank band: B reads in the height A does');
      assert.equal(rest.composer?.top, fromA.composer?.top, 'the composer where it is under A');
    }
  });
}
test('a session opened cold at a record outside its tail: from the first frame it is shown, the record stands where it rests', async (t) => {
  const p = await docked(t);
  await p.act(() => {
    window.rig.core.seed('A', 30, { tools: 1 });
    window.rig.core.seed('B', 300, { tools: 1, rich: true });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.run(() => window.rig.reclaim());
  const { frames, painted } = await paintedSwitch(p, {
    from: 'A',
    to: 'B',
    act: (rig) => rig.openAt('B', 'B-u40'),
    at: steps(3, 6, 9, 12, 15, 18),
    count: 60,
  });
  assertDrawnOne(frames, 'B at a record');
  assertPaintedOne(t, painted, 'B at a record');
  const seen = movesAfterShown(frames, 'B');
  assert.ok(
    frames[seen.shown - 1]?.shown?.some((entry) => entry.startsWith('B:B-u40@')),
    'the record is in view in the first frame'
  );
  assert.deepEqual(seen.moves, [], 'nothing of B moves once it is shown');
  assert.ok(seen.shown <= 6 + SLACK_FRAMES, `shown in frame ${seen.shown}, the record's window answered in frame 6`);
});

test('a return to a kept session: shown at rest in the frame of the switch, with nothing of the other', async (t) => {
  const p = await docked(t);
  await p.act(() => {
    for (const id of ['A', 'B']) window.rig.core.seed(id, 30, { tools: 1, rich: true });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.act(() => window.rig.ws.open(window.rig.ws.session('B')));
  const { frames, painted } = await paintedSwitch(p, {
    from: 'B',
    to: 'A',
    act: (rig) => rig.ws.open(rig.ws.session('A')),
    count: 20,
    held: false,
  });
  assertDrawnOne(frames, 'warm A');
  assertPaintedOne(t, painted, 'warm A');
  const seen = movesAfterShown(frames, 'A');
  assert.equal(seen.shown, 1, 'A is shown in the frame of the switch');
  assert.deepEqual(seen.moves, [], 'nothing of A moves once it is shown');
});

// Latency, by the frame the incoming conversation is first shown against the frame the core answered its reads: the
// switch's own cost on top of the core's. Measured on 1.5.6 before this change (the same rig): a return to a kept
// session and a cold one the core answers at once both shown in frame 1, one whose transcript read the core answers in
// frame 3 shown in frame 3, and one whose dock read the core answers in frame 4 shown in frame 1 (the dock is no part of
// the entry). A regression past one frame over the frame the last transcript read answers fails, and a dock read held
// to frame 4 (12 files, or 243) is not waited for.
const BASELINE = { warm: 1, cold: 1, read: 3, dock: 1, large: 1 };
const ANSWERED = { cold: 1, read: 3, dock: 4, large: 4 };
test('switch latency: a kept session in the frame of the switch; a cold one within a frame of its last transcript read answering, its dock reads not waited for', async (t) => {
  const p = await docked(t);
  await p.act(() => {
    for (const id of ['A', 'B', 'C', 'D', 'E', 'F']) window.rig.core.seed(id, 30, { tools: 1, rich: true });
    window.rig.core.sessionChanges('E', 12);
    window.rig.core.sessionChanges('F', 243);
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.act(() => window.rig.ws.open(window.rig.ws.session('B')));
  /** The frame `id`'s rows are first shown in, and the ms from the switch's frame to when it is shown. */
  const latency = async (id, at = {}) => {
    const frames = paneFrames(
      await p.frames(new Function('rig', `rig.ws.open(rig.ws.session('${id}'))`), { count: 40, at })
    );
    const shown = frames.findIndex((view) => view.session === id && view.shown !== null);
    assert.ok(shown >= 0, `${id} is shown`);
    return { shown: shown + 1, ms: Math.round(frames[shown].time - frames[0].time) };
  };
  const measured = { warm: await latency('A'), cold: await latency('C') };
  await p.run(() => window.rig.core.hold());
  measured.read = await latency('D', { [ANSWERED.read]: ({ core }) => core.release() });
  await p.run(() => window.rig.core.holdReviews());
  measured.dock = await latency('E', { [ANSWERED.dock]: ({ core }) => core.answerReviews() });
  await p.run(() => window.rig.core.holdReviews());
  measured.large = await latency('F', { [ANSWERED.large]: ({ core }) => core.answerReviews() });
  t.diagnostic(
    Object.entries(measured)
      .map(([kind, { shown, ms }]) => `${kind}: frame ${shown} (1.5.6: ${BASELINE[kind]}), ${ms} ms`)
      .join('; ')
  );
  assert.equal(measured.warm.shown, 1, 'a warm return is shown in the frame of the switch');
  for (const kind of ['cold', 'read'])
    assert.ok(
      measured[kind].shown <= ANSWERED[kind] + SLACK_FRAMES,
      `${kind}: shown in frame ${measured[kind].shown}, its last read answered in frame ${ANSWERED[kind]}`
    );
  for (const kind of ['dock', 'large'])
    assert.ok(
      measured[kind].shown <= BASELINE[kind] + SLACK_FRAMES,
      `${kind}: shown in frame ${measured[kind].shown}, not waiting for its dock read (answered in frame ${ANSWERED[kind]})`
    );
});
