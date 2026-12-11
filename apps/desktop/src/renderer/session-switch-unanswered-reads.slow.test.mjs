import assert from 'node:assert/strict';
import test from 'node:test';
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
