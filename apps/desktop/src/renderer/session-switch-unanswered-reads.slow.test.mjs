import assert from 'node:assert/strict';
import test from 'node:test';
import { TRANSCRIPT_READ_TIMEOUT_MS } from '../shared/transcript-read-policy.ts';
import { paneFrames } from './test-support/session-switch-rig.mjs';
import {
  assertAtEnd,
  assertHandover,
  assertPainted,
  describe,
  one,
  open,
  rig,
} from './test-support/session-switch-transcript.mjs';

// ───────────────────────────── reads of the core that never answer ─────────────────────────────

/** Session A, whose turns around turn 40 and whose last ones each wrote a file: the turn's own `write` call names it,
 *  and the core's read of the turn's changes lists `listed` (the same file, unless given). */
const withChanges = (listed) => {
  const turns = [38, 39, 40, 41, 42, 298, 299, 300];
  window.rig.core.seed('A', 300, { tools: 1, writes: Object.fromEntries(turns.map((n) => [n, 'src/app.ts'])) });
  for (const n of turns) window.rig.core.changes(`A-u${n}`, listed ?? ['src/app.ts']);
};
/** The changes cards in the pane: how many, how many drawn from the turn's own records, and the files each lists. */
const cards = (p) =>
  p.run(() => {
    const all = [...document.querySelectorAll('.pane-cell .turn-changes-card')];
    return {
      count: all.length,
      recorded: all.filter((card) => card.dataset.source === 'records').length,
      files: all.map((card) => Number(card.dataset.fileCount)),
    };
  });
test('a cold return to a session whose changed files are no longer held never blocks on unanswered reads, and fills in place when they answer', async (t) => {
  const p = await rig(t, { virtualTime: true });
  await p.act(withChanges);
  await p.act(() => window.rig.ws.open(window.rig.ws.session('A')));
  await p.act(() => window.rig.openAt('A', 'A-u40'));
  assert.ok((await cards(p)).count > 0, 'the reader left rows with cards');
  for (let n = 0; n < 4; n += 1) {
    await p.act((id) => {
      window.rig.core.seed(id, 12);
      window.rig.ws.open(window.rig.ws.session(id));
    }, `M${n}`);
  }
  // Nothing of A's cards is held, and the core answers them only later.
  await p.run(() => {
    window.rig.reclaim();
    window.rig.forgetChanges();
    window.rig.core.holdReads();
  });
  const before = await one(p);
  const frames = paneFrames(
    await p.frames(open('A'), {
      count: 30,
      at: {
        8: ({ advance }) => advance(90_000),
        14: ({ advance }) => advance(90_000),
        18: ({ core }) => core.answerReads(),
      },
    })
  );
  const arrived = assertHandover(frames, before, 'A', 'cold return, changes read late');
  assert.ok(
    arrived >= 0 && arrived < 8,
    `cold return reveals immediately without blocking on changes reads (frame ${arrived + 1})`
  );
  assertAtEnd(frames.slice(arrived), 'A:A-r300', 'cold return, changes read late');
  const drawn = await cards(p);
  assert.ok(
    drawn.count > 0 && drawn.recorded === 0,
    `once answered, cards hold the core's reply in place (${JSON.stringify(drawn)})`
  );
});

/** The cards on rows in view, top to bottom: the files each lists, and its read's state. */
const cardsInView = (p) =>
  p.run(() =>
    [...document.querySelectorAll('.pane-cell .transcript-virtual-row')]
      .filter((row) => {
        const box = row.getBoundingClientRect();
        const view = row.closest('.transcript').getBoundingClientRect();
        return box.bottom > view.top && box.top < view.bottom;
      })
      .sort((a, b) => a.getBoundingClientRect().top - b.getBoundingClientRect().top)
      .flatMap((row) =>
        [...row.querySelectorAll('.turn-changes-card')].map((card) => [
          Number(card.dataset.fileCount),
          card.dataset.read ?? '',
        ])
      )
  );
/** Session A shown at its end, where its last turn then runs and ends, writing one file where the core lists two;
 *  the read is held, so the card the turn's end shows is drawn from its records. */
async function lastTurnEndsReadDiffering(p, extra = { path: 'build/out.js', outsideTools: true }) {
  await p.act(() => {
    window.rig.core.seed('A', 299, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.act((extra) => {
    window.rig.core.changes('A-u300', ['src/app.ts', extra]);
    window.rig.core.holdReads();
    window.rig.core.turn('A', { tools: 1, writes: { 300: ['src/app.ts'] } });
  }, extra);
  const view = await one(p);
  assert.equal(view.following, true);
  assert.deepEqual((await cardsInView(p)).at(-1), [1, ''], "the last turn's card, from its records");
  return view;
}

test('a held card with an unshown revertable file blocks whole-turn Undo until revealed via Show 1 more file', async (t) => {
  const p = await rig(t, { virtualTime: true });
  await lastTurnEndsReadDiffering(p, 'src/extra.ts');
  await p.act(() => window.rig.wheel('pane-1', -40));
  await p.frames(({ core }) => core.answerReads(), { count: 12 });
  assert.deepEqual((await cardsInView(p)).at(-1), [1, 'updating']);
  const state = () =>
    p.run(() => ({
      reverts: window.rig.core.capabilityCalls().filter((name) => /revert/i.test(name)).length,
      update: document.querySelector('.pane-cell .turn-changes-card .turn-changes-update')?.textContent ?? null,
      undoDisabled:
        document
          .querySelector('.pane-cell .turn-changes-card .turn-changes-action')
          ?.matches(':disabled, [aria-disabled]') ?? true,
      fileCount: Number(document.querySelector('.pane-cell .turn-changes-card')?.dataset.fileCount ?? 0),
    }));
  const before = await state();
  assert.equal(before.update, 'Show 1 more file');
  assert.equal(before.undoDisabled, true, 'whole-turn Undo is blocked while a hidden revertable file is unshown');
  await p.act(() => document.querySelector('.pane-cell .turn-changes-card .turn-changes-update').click());
  const revealed = await state();
  assert.equal(revealed.fileCount, 2, 'clicking Show 1 more file reveals the hidden revertable file');
  assert.equal(revealed.undoDisabled, false, 'whole-turn Undo unlocks once every covered file is visible');
  await p.act(() => document.querySelector('.pane-cell .turn-changes-card .turn-changes-action').click());
  assert.equal((await state()).reverts, before.reverts + 1, 'whole-turn Undo acts once all files are shown');
});

/** Whether a pane says its session cannot be read (the transcript read's failure, with its Retry). */
const unavailable = (p) => p.run(() => Boolean(document.querySelector('.pane-cell .session-unavailable')));

// The dock's bands (Files, Git, turn review) are no part of a conversation's entry: each settles on its own read. With
// those reads never answered, the session is shown in the frames an entry takes, cold and warm, with no cover and no
// Retry however long they stay out.
test('a session whose dock reads never answer, its Files band to come: shown in the usual frames, cold and warm, with no cover and no Retry past a read’s bound', async (t) => {
  const p = await rig(t, { virtualTime: true });
  await p.act(() => {
    window.rig.core.seed('A', 30, { tools: 1 });
    window.rig.core.seed('B', 300, { tools: 1 });
    window.rig.core.sessionChanges('B', 12);
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.run(() => window.rig.core.holdReviews());
  t.after(() => p.run(() => window.rig.core.answerReviews()).catch(() => {}));
  const cold = paneFrames(await p.frames(open('B'), { count: 12, rest: false }));
  const inCold = cold.findIndex((view) => view.session === 'B' && view.shown !== null);
  assert.ok(inCold >= 0 && inCold <= 1, `cold B is shown by frame 2 (frame ${inCold + 1}, ${describe(cold.at(-1))})`);
  for (const [index, view] of cold.entries())
    assert.ok(!view.cover && !view.unavailable, `cold B: frame ${index + 1} has no cover (${describe(view)})`);
  assertPainted(cold.slice(inCold), 'cold B');
  // Past the bound a read of the transcript has: still shown, nothing given up on.
  await p.run((ms) => new Promise((resolve) => setTimeout(resolve, ms)), TRANSCRIPT_READ_TIMEOUT_MS + 1000);
  const [waited] = await p.run(() => window.rig.view());
  assert.ok(waited.session === 'B' && waited.shown !== null && !waited.cover, `B stays shown (${describe(waited)})`);
  assert.equal(await unavailable(p), false, 'no Retry is offered');
  assert.ok((await p.run(() => window.rig.core.heldReviews())) > 0, 'the dock reads are still out');
  await p.act(() => window.rig.ws.open(window.rig.ws.session('A')));
  const warm = paneFrames(await p.frames(open('B'), { count: 8, rest: false }));
  assert.equal(
    warm.findIndex((view) => view.session === 'B' && view.shown !== null),
    0,
    'warm B is shown in the frame of the switch'
  );
  assertPainted(warm, 'warm B');
  for (const [index, view] of warm.entries())
    assert.ok(!view.cover && !view.unavailable, `warm B: frame ${index + 1} has no cover (${describe(view)})`);
});
