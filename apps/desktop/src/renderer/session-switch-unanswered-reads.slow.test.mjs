import assert from 'node:assert/strict';
import test from 'node:test';
import { TRANSCRIPT_READ_TIMEOUT_MS } from '../shared/transcript-read-policy.ts';
import { paneFrames } from './test-support/session-switch-rig.mjs';
import {
  assertAtEnd,
  assertHandover,
  assertPainted,
  assertStill,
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
const cardRows = (view) => view.shown.filter((entry) => /A:A-r(38|39|40|41|42)@/.test(entry));

test("a search hit on turns whose changed files are never read: each card is drawn in the first frame from its turn's own records, and the read answered later moves nothing", async (t) => {
  const p = await rig(t);
  await p.act(withChanges);
  await p.act(() => window.rig.ws.open(window.rig.ws.session('A')));
  await p.run(() => {
    window.rig.forgetChanges();
    window.rig.core.holdReads();
  });
  const frames = paneFrames(
    await p.frames(({ openAt }) => openAt('A', 'A-u40'), {
      count: 20,
      at: { 6: ({ advance }) => advance(90_000), 12: ({ advance }) => advance(90_000) },
    })
  );
  assertPainted(frames, 'hit on turns with unread changes');
  const arrived = frames.findIndex((view) => view.shown.some((entry) => entry.startsWith('A:A-u40@')));
  assert.ok(arrived >= 0, 'the hit is presented with its changes unread');
  assert.ok((await p.run(() => window.rig.core.heldReads())) > 0, 'the reads are still out');
  const presented = frames.at(-1);
  assertStill(frames.slice(arrived), presented, 'once the hit is shown');
  assert.ok(cardRows(presented).length > 0, 'a turn that changed a file is in view');
  const drawn = await cards(p);
  assert.ok(
    drawn.count > 0 && drawn.recorded === drawn.count,
    `the cards are drawn from the records (${JSON.stringify(drawn)})`
  );
  // The reads are answered with the files the records named: the cards are filled in, at the size they had.
  const after = paneFrames(await p.frames(({ core }) => core.answerReads(), { count: 12 }));
  assertStill(after, presented, 'the changes read answered after the hit is shown');
  const filled = await cards(p);
  assert.equal(filled.count, drawn.count);
  assert.equal(filled.recorded, 0, 'each card now shows what the core read');
});

test('a cold return to a session whose changed files are no longer held never blocks on unanswered reads, and fills in place when they answer', async (t) => {
  const p = await rig(t);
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

// A read whose card would change the row's height: what the turn's records named and what the core lists differ.
for (const [what, written, listed, before, after] of [
  [
    'a file the records did not name (changed by a shell command): the card grows',
    ['src/app.ts'],
    ['src/app.ts', 'build/out.js'],
    1,
    2,
  ],
  ['files where the records named none: a card appears', [], ['build/out.js'], 0, 1],
  ['no file where the records named one: the card goes', ['src/app.ts'], [], 1, 0],
]) {
  test(`the read lists ${what}, only once its row is out of view; nothing in view moves`, async (t) => {
    const p = await rig(t);
    await p.act(
      ({ written, listed }) => {
        const turns = [38, 39, 40, 41, 42];
        window.rig.core.seed('A', 300, { tools: 1, writes: Object.fromEntries(turns.map((n) => [n, written])) });
        for (const n of turns) window.rig.core.changes(`A-u${n}`, listed);
        window.rig.ws.open(window.rig.ws.session('A'));
      },
      { written, listed }
    );
    await p.run(() => window.rig.core.holdReads());
    await p.act(() => window.rig.openAt('A', 'A-u40'));
    const presented = await one(p);
    const drawn = await cards(p);
    assert.ok(
      drawn.files.every((count) => count === before),
      `from the records: ${before} file (${JSON.stringify(drawn)})`
    );
    if (before === 0) assert.equal(drawn.count, 0);
    else assert.ok(drawn.count > 0);
    // The read answers with another card than the rows were presented with.
    const answered = paneFrames(await p.frames(({ core }) => core.answerReads(), { count: 12 }));
    assertStill(answered, presented, 'the read answered while its rows are in view');
    const inView = () =>
      p.run(() =>
        [...document.querySelectorAll('.pane-cell .transcript-virtual-row')]
          .filter((row) => {
            const box = row.getBoundingClientRect();
            // What shows of the transcript: its shell clips what runs on under the dock.
            const view = row.closest('.transcript-shell').getBoundingClientRect();
            return box.bottom > view.top && box.top < view.bottom;
          })
          .flatMap((row) =>
            [...row.querySelectorAll('.turn-changes-card')].map((card) => [
              Number(card.dataset.fileCount),
              card.dataset.read ?? '',
            ])
          )
      );
    for (const [count, read] of await inView()) {
      assert.equal(count, before, 'a card in view is the one presented');
      assert.equal(read, 'updating', 'and says it is being updated');
    }
    // The reader scrolls the rows out of view and back: each is given the read's card on the way.
    for (let step = 0; step < 8; step += 1) await p.act(() => window.rig.wheel('pane-1', 300));
    for (let step = 0; step < 8; step += 1) await p.act(() => window.rig.wheel('pane-1', -300));
    const back = await inView();
    if (after === 0) assert.deepEqual(back, [], 'no card is left on the rows');
    else {
      assert.ok(back.length > 0, 'the rows in view carry cards');
      for (const [count, read] of back) assert.deepEqual([count, read], [after, ''], 'the card the core read');
    }
  });
}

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
test("a session entered at its end whose last turn's read lists more files than its records: reveals without blocking, moves no row when the read answers, and exposes an inline update control", async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('B', 12);
    window.rig.ws.open(window.rig.ws.session('B'));
  });
  const before = await one(p);
  await p.run(() => {
    window.rig.core.seed('A', 300, { tools: 1, writes: { 300: ['src/app.ts'] } });
    window.rig.core.changes('A-u300', ['src/app.ts', { path: 'build/out.js', outsideTools: true }]);
    window.rig.core.holdReads();
  });
  const frames = paneFrames(await p.frames(open('A'), { count: 24, at: { 8: ({ core }) => core.answerReads() } }));
  const arrived = assertHandover(frames, before, 'A', 'entry with its last card unread');
  assert.ok(arrived >= 0 && arrived < 8, `A is shown without blocking on unread changes (frame ${arrived + 1})`);
  assert.deepEqual((await cardsInView(p)).at(-1), [1, 'updating'], 'kept at frame-1 height while visible');
  assert.equal(
    await p.run(() => document.querySelector('.pane-cell .turn-changes-card .turn-changes-update')?.textContent),
    'Show 1 more file',
    'inline update control exposes the extra shell-made file'
  );
  const view = await one(p);
  assert.deepEqual(view.shown, frames.at(-1).shown, 'nothing moved after the entry');
  assert.equal(view.following, true);
  assert.ok(Math.abs(view.gap) <= 1, `the view is on the end (${view.gap})`);
  assert.equal(
    await p.run(() =>
      document.querySelector('.pane-cell .turn-changes-card .turn-changes-action').matches(':disabled, [aria-disabled]')
    ),
    false,
    "Undo is the reader's on the first press"
  );
});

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

test('the card of a turn that ended in view, the reader scrolled up from the end: it keeps what it shows; back on the end it takes the read', async (t) => {
  const p = await rig(t);
  await lastTurnEndsReadDiffering(p);
  await p.act(() => window.rig.wheel('pane-1', -40));
  const presented = await one(p);
  assert.equal(presented.following, false);
  assert.deepEqual((await cardsInView(p)).at(-1), [1, ''], 'the card is still in view');
  const frames = paneFrames(await p.frames(({ core }) => core.answerReads(), { count: 12 }));
  assertStill(frames, presented, 'the read answered under a reader off the end');
  assert.deepEqual((await cardsInView(p)).at(-1), [1, 'updating']);
  // The reader goes back to the end: the list follows it again, and the card is the read's.
  for (let step = 0; step < 4 && !(await one(p)).following; step += 1)
    await p.act(() => window.rig.wheel('pane-1', 400));
  const back = await one(p);
  assert.equal(back.following, true);
  assert.deepEqual((await cardsInView(p)).at(-1), [2, '']);
  assert.ok(Math.abs(back.gap) <= 1, `the view is on the end (${back.gap})`);
});

test('a card with a held read shows an inline update control and lets the first press on Undo act without swallowing it', async (t) => {
  const p = await rig(t);
  await lastTurnEndsReadDiffering(p);
  await p.act(() => window.rig.wheel('pane-1', -40));
  await p.frames(({ core }) => core.answerReads(), { count: 12 });
  assert.deepEqual((await cardsInView(p)).at(-1), [1, 'updating']);
  const state = () =>
    p.run(() => ({
      calls: window.rig.core.capabilityCalls().filter((name) => name !== 'getTurnChanges'),
      panes: document.querySelectorAll('.pane-cell').length,
      update: document.querySelector('.pane-cell .turn-changes-card .turn-changes-update')?.textContent ?? null,
      undoDisabled:
        document
          .querySelector('.pane-cell .turn-changes-card .turn-changes-action')
          ?.matches(':disabled, [aria-disabled]') ?? true,
    }));
  const before = await state();
  assert.equal(before.update, 'Show 1 more file', 'visible inline update control is shown');
  assert.equal(before.undoDisabled, false, 'Undo is immediately enabled once the read answered');
  // The VERY FIRST press on Undo acts immediately (never swallowed).
  await p.act(() => document.querySelector('.pane-cell .turn-changes-card .turn-changes-action').click());
  const acted = await state();
  const asked = acted.calls.slice(before.calls.length);
  assert.equal(
    asked.filter((name) => /revert/i.test(name)).length,
    1,
    `first click on Undo asks the core immediately (${asked})`
  );
  assert.equal(acted.panes, before.panes, 'no diff pane opened');
});

test('a held card with an unshown revertable file blocks whole-turn Undo until revealed via Show 1 more file', async (t) => {
  const p = await rig(t);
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

test('session switch and cold return on turns carrying turnEnd.changes with shell-made files: frame-1 complete, zero shift, shell-made never blocks turn Undo', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    // Turn 299: shell-only (view-only, not undoable). Turn 300: tool edit + shell-made file (Undo enabled for tool edit).
    window.rig.core.changes('A-u299', [
      { path: 'build/gen.js', status: 'A', outsideTools: true },
      { path: 'dist/bundle.js', status: 'M', outsideTools: true },
    ]);
    window.rig.core.changes('A-u300', [{ path: 'build/out.js', status: 'A', outsideTools: true }, 'src/app.ts']);
    window.rig.core.seed('A', 300, {
      tools: 1,
      writes: { 300: ['src/app.ts'] },
      turnEndChanges: { 299: true, 300: true },
    });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  for (let n = 0; n < 4; n += 1) {
    await p.act((id) => {
      window.rig.core.seed(id, 12);
      window.rig.ws.open(window.rig.ws.session(id));
    }, `M${n}`);
  }
  await p.run(() => {
    window.rig.reclaim();
    window.rig.forgetChanges();
    window.rig.core.holdReads();
  });
  const before = await one(p);
  const frames = paneFrames(
    await p.frames(open('A'), {
      count: 28,
      at: { 12: ({ core }) => core.answerReads() },
    })
  );
  const arrived = assertHandover(frames, before, 'A', 'cold return with turnEnd.changes shell-made files');
  assert.ok(arrived >= 0 && arrived < 12, `revealed before reads answered (frame ${arrived + 1})`);
  assertAtEnd(frames.slice(arrived), 'A:A-r300', 'cold return with turnEnd.changes shell-made files');
  const readSummary = await p.run(() =>
    [...document.querySelectorAll('.pane-cell .turn-changes-card')].map((card) => ({
      files: Number(card.dataset.fileCount),
      read: card.dataset.read ?? '',
      update: card.querySelector('.turn-changes-update')?.textContent ?? null,
      undoDisabled: card.querySelector('.turn-changes-action')?.disabled ?? null,
      fileUndoDisabled: [...card.querySelectorAll('.turn-changes-file .turn-review-revert')].map((btn) => btn.disabled),
    }))
  );
  assert.ok(readSummary.length >= 2, `both sealed turns rendered cards (${JSON.stringify(readSummary)})`);
  const shellOnly = readSummary.at(-2);
  const mixed = readSummary.at(-1);
  assert.deepEqual(
    shellOnly,
    { files: 2, read: '', update: null, undoDisabled: true, fileUndoDisabled: [true, true] },
    'shell-only turn is view-only (not undoable) with zero update/pill'
  );
  assert.deepEqual(
    mixed,
    { files: 2, read: '', update: null, undoDisabled: false, fileUndoDisabled: [true, false] },
    'mixed turn keeps turn Undo enabled over tool edit while shell-made row stays view-only'
  );
});

test("two panes on one session: each pane's preview and changes cards stand on what that pane drew, also when the other pane's cards go", async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('A', 30, { tools: 1 });
    window.rig.core.seed('B', 12);
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.act(() => window.rig.ws.split(window.rig.ws.session('A')));
  // The turn writes a page its reply links and a file; the core reads back the file and one a command made, not the
  // page: no card can take that read without a preview going.
  await p.act(() => {
    const { core } = window.rig;
    core.changes('A-u31', ['src/app.ts', { path: 'build/out.js', outsideTools: true }]);
    core.holdReads();
    core.prompt('A');
    core.tool('A', 'A-w31', { name: 'write', input: { path: 'src/page.html', content: '<h1>hi</h1>\n' } });
    core.tool('A', 'A-w31.1', { name: 'write', input: { path: 'src/app.ts', content: 'one\ntwo\n' } });
    core.reply('A', { body: 'Open [the page](src/page.html) to see it.' });
    core.end('A', {
      changes: {
        root: 'C:/repo',
        files: [
          { path: 'src/page.html', status: 'A', additions: 1, deletions: 0, state: 'applied' },
          { path: 'src/app.ts', status: 'M', additions: 2, deletions: 0, state: 'applied' },
        ],
      },
    });
  });
  const cardsOf = (pane) =>
    p.run(
      (pane) =>
        [
          ...document.querySelectorAll(
            `#pane-conversation-slot-${pane} > .persistent-pane-surface:not([data-retained]):not([data-preparing]) :is(.transcript-visualize-turn, .turn-changes-card)`
          ),
        ].map((card) =>
          card.dataset.visualizeCount
            ? `previews ${card.dataset.visualizeCount}`
            : `files ${card.dataset.fileCount}${card.dataset.read ? `/${card.dataset.read}` : ''}`
        ),
      pane
    );
  const drawn = ['previews 1', 'files 1'];
  assert.deepEqual(await cardsOf('pane-1'), drawn, 'the turn end draws its records in the first pane');
  assert.deepEqual(await cardsOf('pane-2'), drawn, 'and in the second');
  await p.act(() => window.rig.wheel('pane-1', -40));
  await p.act(() => window.rig.core.answerReads());
  const kept = ['previews 1', 'files 1/updating'];
  assert.deepEqual(await cardsOf('pane-1'), kept, "the first pane's reader keeps what was drawn");
  assert.deepEqual(await cardsOf('pane-2'), kept, 'the second pane would lose a preview: it keeps it too');
  // The second pane shows another session: its cards go, and the first pane's stand as they were.
  await p.act(() => window.rig.ws.replace(window.rig.ws.session('B'), 'pane-2'));
  assert.deepEqual(await cardsOf('pane-1'), kept, "the other pane's cards going takes nothing from this one");
});

test('a turn that wrote several files in a row (one card of calls in the transcript): its changes card lists them from the first frame, the read unanswered', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    const turns = [38, 39, 40, 41, 42];
    window.rig.core.seed('A', 300, {
      tools: 1,
      writes: Object.fromEntries(turns.map((n) => [n, ['src/app.ts', 'src/list.ts', 'src/row.ts']])),
    });
    for (const n of turns) window.rig.core.changes(`A-u${n}`, ['src/app.ts', 'src/list.ts', 'src/row.ts']);
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.run(() => window.rig.core.holdReads());
  const frames = paneFrames(await p.frames(({ openAt }) => openAt('A', 'A-u40'), { count: 16 }));
  assertPainted(frames, 'several writes');
  const arrived = frames.findIndex((view) => view.shown.some((entry) => entry.startsWith('A:A-u40@')));
  const presented = frames.at(-1);
  assertStill(frames.slice(arrived), presented, 'once the hit is shown');
  const drawn = await cards(p);
  assert.ok(drawn.count > 0 && drawn.recorded === drawn.count, `from the records (${JSON.stringify(drawn)})`);
  assert.ok(
    drawn.files.every((count) => count === 3),
    `each card lists the three files (${JSON.stringify(drawn)})`
  );
  const after = paneFrames(await p.frames(({ core }) => core.answerReads(), { count: 12 }));
  assertStill(after, presented, 'the read answered with the same files');
});

test('a session opened while its changes are answered is drawn with the cards of the turns in view', async (t) => {
  const p = await rig(t);
  await p.act(withChanges);
  await p.act(() => window.rig.ws.open(window.rig.ws.session('A')));
  const drawn = await cards(p);
  assert.ok(drawn.count > 0, 'the cards of the turns in view are drawn');
});

test('a switch to a session whose dock reads are never answered: the session is presented, and the reads answered later move no row', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('A', 300, { tools: 1 });
    window.rig.core.seed('B', 300, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.run(() => window.rig.wheel('pane-1', -3000));
  const left = await one(p);
  // No dock read is answered from here on: B's entry, and A's on its return.
  await p.run(() => window.rig.core.holdReviews());
  const fromA = await one(p);
  const toB = paneFrames(await p.frames(open('B'), { count: 24, at: { 8: ({ advance }) => advance(90_000) } }));
  const inB = assertHandover(toB, fromA, 'B', 'entry with the dock unread');
  assert.ok(inB >= 0 && inB < 8, `B is presented without the read (frame ${inB + 1})`);
  const fromB = toB.at(-1);
  const back = paneFrames(await p.frames(open('A'), { count: 24, at: { 8: ({ advance }) => advance(90_000) } }));
  const inA = assertHandover(back, fromB, 'A', 'return with the dock unread', left);
  assert.ok(inA >= 0 && inA < 8, `A is presented without the read (frame ${inA + 1})`);
  assert.ok((await p.run(() => window.rig.core.heldReviews())) > 0, 'the reads are still out');
  const presented = back.at(-1);
  const after = paneFrames(await p.frames(({ core }) => core.answerReviews(), { count: 16 }));
  assertStill(after, presented, 'the dock reads answered after the return');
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

/** Where `view`'s reader reads: at the followed end, its last row and how far that row's bottom is above the dock (the
 *  end the list keeps in view over the dock); scrolled up, the last row in view at its offset, and every row in view at
 *  its own. */
const readingPosition = (view, atEnd) =>
  atEnd
    ? { last: view.last?.key, aboveDock: Math.round((view.dock - (view.last?.bottom ?? 0)) * 10) / 10 }
    : { last: view.last, shown: view.shown };

/** Every frame of `frames` shows the session `before` shows, its reader reading where it did in `before`. */
function assertReadingKept(frames, before, atEnd, label) {
  const expected = readingPosition(before, atEnd);
  for (const [index, view] of frames.entries()) {
    assert.ok(
      view?.session === before.session && view.shown !== null,
      `${label}: frame ${index + 1} shows ${view ? describe(view) : 'nothing'}`
    );
    assert.deepEqual(readingPosition(view, atEnd), expected, `${label}: frame ${index + 1} (${describe(view)})`);
  }
}

// A band that opens, changes height or closes after the conversation is shown moves the list's inset under its reader: a
// reader at the end keeps the end in view over the dock, one scrolled up keeps the rows where they are, and the band
// closing leaves the rows where they are for both. The band opens from a late dock read (the session's changed files),
// grows and shrinks back with an approval card in the composer's place, and closes from a later read listing nothing.
for (const panes of ['one pane', 'split panes'])
  for (const entry of ['cold', 'warm'])
    for (const place of ['at the end', 'scrolled up'])
      test(`a late dock band, ${panes}, ${entry} entry, the reader ${place}: opening, changing height and closing, its reading position is kept in every frame`, async (t) => {
        const p = await rig(t);
        const split = panes === 'split panes';
        const atEnd = place === 'at the end';
        const leaf = split ? 'pane-2' : 'pane-1';
        await p.act(() => {
          for (const id of ['A', 'B', 'C']) window.rig.core.seed(id, 300, { tools: 1 });
          window.rig.core.sessionChanges('B', 12);
          window.rig.ws.open(window.rig.ws.session('A'));
        });
        if (split) {
          await p.act(() => window.rig.ws.split(window.rig.ws.session('C'), 'pane-1', 'pane-2'));
          await p.act(() => window.rig.ws.focus('pane-2'));
        }
        const go = (id) => new Function(`window.rig.ws.open(window.rig.ws.session('${id}'), '${leaf}')`);
        const scrollUp = new Function(`window.rig.wheel('${leaf}', -3000)`);
        const of = (views) => views.find((view) => view.pane === leaf);
        await p.run(() => window.rig.core.holdReviews());
        t.after(() => p.run(() => window.rig.core.answerReviews()).catch(() => {}));
        if (entry === 'warm') {
          await p.act(go('B'));
          if (!atEnd) await p.act(scrollUp);
          await p.act(go(split ? 'C' : 'A'));
        }
        const entered = paneFrames(await p.frames(go('B'), { count: 12 }), leaf);
        const arrived = entered.findIndex((view) => view?.session === 'B' && view.shown !== null);
        assert.ok(
          arrived >= 0 && arrived <= (entry === 'warm' ? 0 : 1),
          `B is shown in the usual frames, its dock reads out (frame ${arrived + 1})`
        );
        for (const [index, view] of entered.entries())
          assert.ok(!view?.cover && !view?.unavailable, `entry: frame ${index + 1} has no cover`);
        if (entry === 'cold' && !atEnd) await p.act(scrollUp);
        let before = of(await p.act(() => {}));
        assert.equal(before.following, atEnd, `the reader is ${place} (${describe(before)})`);
        assert.ok((await p.run(() => window.rig.core.heldReviews())) > 0, 'the dock reads are out');
        const sibling = split ? (await p.act(() => {})).find((view) => view.pane === 'pane-1') : null;

        const opening = await p.frames(({ core }) => core.answerReviews(), { count: 40 });
        const opened = paneFrames(opening, leaf);
        assertReadingKept(opened, before, atEnd, 'the band opening');
        assert.ok(opened.at(-1).dock < before.dock, `the band opened (${before.dock}\u2192${opened.at(-1).dock})`);
        if (sibling) assertStill(paneFrames(opening, 'pane-1'), sibling, 'the other pane');

        before = opened.at(-1);
        const grown = paneFrames(await p.frames(({ core }) => core.ask('B', 'approval'), { count: 40 }), leaf);
        assertReadingKept(grown, before, atEnd, 'the band growing');
        assert.notEqual(grown.at(-1).dock, before.dock, 'the band changed height');

        before = grown.at(-1);
        const shrunk = paneFrames(await p.frames(({ core }) => core.answer('B'), { count: 60 }), leaf);
        assertReadingKept(shrunk, before, atEnd, 'the band shrinking');

        before = shrunk.at(-1);
        await p.run(() => window.rig.core.sessionChanges('B', 0));
        // The emptied band keeps its room through the island's grace before it closes (ISLAND_COLLAPSE_GRACE_MS).
        const closed = paneFrames(await p.frames(({ mutated }) => mutated('B'), { count: 120 }), leaf);
        assertReadingKept(closed, before, false, 'the band closing');
        assert.equal(closed.at(-1).following, atEnd, 'the reader is where they were');
        assert.ok(closed.at(-1).dock > before.dock, `the band closed (${before.dock}\u2192${closed.at(-1).dock})`);
      });

// A dock whose height is moving (a card arriving) when a conversation is put up again is no wait of its reveal: the list
// takes the dock's height in each layout pass, and the conversation is shown in the pass its own rows rest in, whatever
// height the dock is at then. Here a face its rows use is still loading when the pane comes back, and lands mid-motion.
test('a return to a kept session while its dock is moving, a face of its rows landing mid-motion: shown as the face lands, the motion still running', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    for (const id of ['A', 'B']) window.rig.core.seed(id, 300, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  const [before] = await p.act(() => window.rig.ws.open(window.rig.ws.session('B')));
  const restore = () => {
    delete document.fonts.status;
    delete document.fonts.check;
    window.__slotMotion?.release();
    delete window.__slotMotion;
  };
  t.after(() => p.run(restore).catch(() => {}));
  const count = 90;
  // Pin B's real slot height animation at playbackRate 0 and sample one 60 Hz step per hook once its two-rAF start
  // resolves startTime, because document.timeline runs on wall time rather than the harness clock.
  const hasSlot = await p.run(() => {
    const STEP_MS = 16;
    const slot = [...document.querySelectorAll('.persistent-pane-surface')]
      .find((surface) => surface.querySelector('.transcript')?.dataset.sessionKey === 'B')
      ?.querySelector('.composer-island-slot');
    if (!slot) return false;
    let motion = null;
    const step = () => {
      const active =
        slot
          .getAnimations()
          .find((animation) =>
            animation.effect?.getKeyframes?.().some((keyframe) => Object.hasOwn(keyframe, '--island-slot-height'))
          ) ?? null;
      if (active && active !== motion) {
        motion = active;
        motion.playbackRate = 0;
      }
      if (!motion || motion.playState === 'finished' || motion.playState === 'idle' || motion.startTime === null) {
        return;
      }
      const duration = Number(motion.effect.getTiming().duration);
      const next = (Number(motion.currentTime) || 0) + STEP_MS;
      if (next >= duration) {
        motion.playbackRate = 1;
        motion.finish();
      } else {
        motion.currentTime = next;
      }
    };
    const release = () => {
      if (motion?.playbackRate === 0) motion.playbackRate = 1;
    };
    const state = () => ({
      playState: motion?.playState ?? null,
      moving: slot.hasAttribute('data-motion'),
    });
    window.__slotMotion = { step, release, state };
    return true;
  });
  assert.ok(hasSlot, "B's composer island slot is mounted");
  const at = Object.fromEntries(
    Array.from({ length: count }, (_, index) => [index + 1, () => window.__slotMotion.step()])
  );
  at[4] = (rig) => {
    window.__slotMotion.step();
    rig.ws.open(rig.ws.session('A'));
  };
  at[6] = (rig) => {
    window.__slotMotion.step();
    Object.defineProperty(document.fonts, 'status', { configurable: true, get: () => 'loading' });
    Object.defineProperty(document.fonts, 'check', { configurable: true, value: () => false });
    rig.ws.open(rig.ws.session('B'));
  };
  at[9] = () => {
    window.__slotMotion.step();
    delete document.fonts.status;
    delete document.fonts.check;
  };
  // A card arrives in B's dock; while its motion runs (200 ms, from its third frame) the pane goes to A, comes back to B
  // as a face starts loading, and the face lands.
  const frames = paneFrames(await p.frames(({ core }) => core.ask('B', 'approval'), { count, at }));
  const away = frames.findIndex((view) => view.session === 'A');
  assert.ok(away >= 0, 'the pane went to A');
  const shown = frames.findIndex((view, index) => index > away && view.session === 'B' && view.shown !== null);
  assert.ok(shown >= 0, `B is shown again (${describe(frames.at(-1))})`);
  const rest = frames.at(-1);
  const motionState = await p.run(() => window.__slotMotion.state());
  t.diagnostic(
    `B shown in frame ${shown + 1}, ${Math.round(frames[shown].time - frames[8].time)} ms after the face landed, its dock at ${frames[shown].dock} (started at ${before.dock}, next ${frames[shown + 1]?.dock}, rests at ${rest.dock})`
  );
  assert.ok(shown >= 8, `B waits for the face its rows use (frame ${shown + 1})`);
  assert.ok(
    shown <= 9,
    `B is shown in the frame the face lands or the next, not after the motion (frame ${shown + 1})`
  );
  assert.ok(
    frames[shown].dock > Math.min(before.dock, rest.dock) && frames[shown].dock < Math.max(before.dock, rest.dock),
    `B is shown mid-motion (${before.dock}→${frames[shown].dock}→${rest.dock})`
  );
  assert.notEqual(frames[shown + 1].dock, frames[shown].dock, "B's dock keeps moving after reveal");
  assert.equal(motionState.moving, false, "B's dock motion reaches rest");
  assert.equal(motionState.playState, 'finished', "B's dock animation finishes");
  assertPainted(frames.slice(shown), 'B once shown');
});

test('a cold return whose replies fail to parse on the worker and on the page: presented with their text, kept at its end', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('A', 60, { tools: 1, long: true });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  for (let n = 0; n < 4; n += 1) {
    await p.act((id) => {
      window.rig.core.seed(id, 12);
      window.rig.ws.open(window.rig.ws.session(id));
    }, `M${n}`);
  }
  await p.run(() => {
    window.rig.reclaim();
    window.rig.core.failParses();
  });
  const frames = paneFrames(await p.frames(open('A'), { count: 24, at: { 8: ({ advance }) => advance(90_000) } }));
  // With no parser to parse them in the entry's commit, the replies are shown before their parses end, and each failed
  // parse draws the reply's text in its place: the end is kept.
  const arrived = frames.findIndex((view) => view.session === 'A' && view.shown !== null);
  assert.ok(arrived >= 0, 'the session is presented');
  for (const view of frames.slice(0, arrived)) {
    assert.ok(view.shown === null ? view.composerUsable : view.session !== 'A', `before A: ${describe(view)}`);
  }
  assertAtEnd(frames.slice(arrived), 'A:A-r60', 'replies that fail to parse');
  const text = await p.run(() => {
    const rows = [...document.querySelectorAll('.pane-cell .transcript-virtual-row .markdown')];
    return {
      rows: rows.length,
      pending: document.querySelectorAll('.pane-cell [data-transcript-pending]').length,
      shown: rows.filter((row) => row.textContent.includes('Reply')).length,
    };
  });
  assert.equal(text.pending, 0, 'no reply is left waiting');
  assert.ok(text.shown > 0 && text.shown === text.rows, `each reply shows its text (${text.shown} of ${text.rows})`);
});
