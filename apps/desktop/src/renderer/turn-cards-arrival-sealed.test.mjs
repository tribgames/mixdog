import assert from 'node:assert/strict';
import test from 'node:test';
import { act } from 'react';
import {
  ROOT,
  assertEndDrawnOnce,
  edit,
  end,
  file,
  held,
  mountPane,
  prompt,
  reply,
  seen,
} from './turn-cards-arrival-fixtures.mjs';

test('a shell-only turn whose turndone carries sealed changes paints its complete card on frame 1 before getTurnChanges answers', async (t) => {
  const view = await mountPane(t);
  view.holdReads = true;
  view.files = [
    { ...file('build/out.js'), status: 'A', additions: 5, deletions: 0 },
    { ...file('src/gen.ts'), status: 'M', additions: 2, deletions: 1 },
  ];
  const OUTSIDE_TOOLS_REASON = 'changed during this turn, outside file tools';
  view.files = [
    {
      ...file('build/out.js'),
      status: 'A',
      additions: 5,
      deletions: 0,
      outsideTools: true,
      revertable: false,
      reason: OUTSIDE_TOOLS_REASON,
    },
    {
      ...file('src/gen.ts'),
      status: 'M',
      additions: 2,
      deletions: 1,
      outsideTools: true,
      revertable: false,
      reason: OUTSIDE_TOOLS_REASON,
    },
  ];
  const shellTool = {
    kind: 'tool',
    id: 'sh1',
    name: 'shell',
    args: { command: 'npm run gen' },
    result: 'ok',
    status: 'done',
    startedAt: 1_100,
    completedAt: 1_200,
  };
  const sealedEnd = {
    ...end,
    changes: {
      root: ROOT,
      files: [
        {
          path: 'build/out.js',
          status: 'A',
          additions: 5,
          deletions: 0,
          outsideTools: true,
          state: 'applied',
          reason: OUTSIDE_TOOLS_REASON,
        },
        {
          path: 'src/gen.ts',
          status: 'M',
          additions: 2,
          deletions: 1,
          outsideTools: true,
          state: 'applied',
          reason: OUTSIDE_TOOLS_REASON,
        },
      ],
    },
  };
  const items = [prompt, shellTool, reply, sealedEnd];
  const frames = [];
  view.renderSync({ items, busy: false });
  frames.push(seen(view));
  const cardBefore = view.card();
  assert.equal(held(view), false, 'never blocks reveal on unanswered read');
  assert.deepEqual(
    [...view.document.querySelectorAll('.turn-changes-file .turn-changes-base')].map((el) => el.textContent),
    ['out.js', 'gen.ts'],
    'frame 1 lists shell-made files in core order'
  );
  await view.releaseReads();
  frames.push(seen(view));
  assert.equal(view.card(), cardBefore, 'same card DOM node kept when read answers');
  assert.equal(
    view.card()?.querySelector('.turn-changes-action')?.disabled,
    true,
    'shell-only view-only files keep Undo disabled'
  );
  assertEndDrawnOnce(
    frames,
    { band: false, footer: true, changes: '2', tiles: 0, tileStates: [] },
    'sealed shell-only turn'
  );
});

test('a sealed turn mixing file-tool edits with shell-made files enables turn Undo without blocking on the shell-made file', async (t) => {
  const OUTSIDE_TOOLS_REASON = 'changed during this turn, outside file tools';
  const view = await mountPane(t);
  view.holdReads = true;
  view.files = [
    {
      ...file('build/out.js'),
      status: 'A',
      additions: 5,
      deletions: 0,
      outsideTools: true,
      revertable: false,
      reason: OUTSIDE_TOOLS_REASON,
    },
    { ...file('src/app.ts'), status: 'M', additions: 2, deletions: 1, revertable: true },
  ];
  const shellTool = {
    kind: 'tool',
    id: 'sh-mix',
    name: 'shell',
    args: { command: 'npm run gen' },
    result: 'ok',
    status: 'done',
    startedAt: 1_100,
    completedAt: 1_200,
  };
  const sealedEnd = {
    ...end,
    changes: {
      root: ROOT,
      files: [
        {
          path: 'build/out.js',
          status: 'A',
          additions: 5,
          deletions: 0,
          outsideTools: true,
          state: 'applied',
          reason: OUTSIDE_TOOLS_REASON,
        },
        { path: 'src/app.ts', status: 'M', additions: 2, deletions: 1, state: 'applied' },
      ],
    },
  };
  const items = [prompt, edit('e1', 'src/app.ts', 1_050), shellTool, reply, sealedEnd];
  const frames = [];
  view.renderSync({ items, busy: false });
  frames.push(seen(view));
  const cardBefore = view.card();
  await view.releaseReads();
  frames.push(seen(view));
  assert.equal(view.card(), cardBefore, 'same card DOM node kept when read answers');
  assert.equal(
    view.card()?.querySelector('.turn-changes-action')?.disabled,
    false,
    'shell-made file does not block whole-turn Undo'
  );
  const fileButtons = [...view.document.querySelectorAll('.turn-changes-file .turn-review-revert')].map(
    (el) => el.disabled
  );
  assert.deepEqual(fileButtons, [true, false], 'shell-made row stays view-only while tool-edited row is undoable');
  assertEndDrawnOnce(
    frames,
    { band: false, footer: true, changes: '2', tiles: 0, tileStates: [] },
    'sealed mixed tool + shell turn'
  );
});

test('a reloaded undone turn carrying state: reverted paints as undone on frame 1 with zero card-kind flip', async (t) => {
  const view = await mountPane(t);
  view.holdReads = true;
  view.files = [
    { ...file('site/page.html'), state: 'reverted' },
    { ...file('src/a.ts'), state: 'reverted' },
  ];
  const linkedReply = { ...reply, text: 'Built [the page](site/page.html).' };
  const undoneEnd = {
    ...end,
    changes: {
      root: ROOT,
      files: [
        { path: 'site/page.html', status: 'M', additions: 2, deletions: 1, state: 'reverted' },
        { path: 'src/a.ts', status: 'M', additions: 2, deletions: 1, state: 'reverted' },
      ],
    },
  };
  const frames = [];
  view.renderSync({ items: [prompt, edit('e1', 'src/a.ts', 1_300), linkedReply, undoneEnd], busy: false });
  frames.push(seen(view));
  assert.deepEqual(
    [...view.document.querySelectorAll('.turn-changes-file')].map((el) => el.dataset.reverted),
    ['true'],
    'frame 1 marks already-undone change row as reverted, never applied'
  );
  assert.equal(
    view.document.querySelector('.transcript-visualize-tile')?.dataset.reverted,
    'true',
    'frame 1 keeps linked file as a preview tile marked reverted'
  );
  assert.equal(
    view.document.querySelector('.transcript-visualize-tile .is-mark')?.textContent,
    'Undone',
    'reverted preview tile says Undone instead of New'
  );
  await view.releaseReads();
  frames.push(seen(view));
  assertEndDrawnOnce(
    frames,
    { band: false, footer: true, changes: '1', tiles: 1, tileStates: ['open'] },
    'reloaded undone turn (state: reverted)'
  );
});

for (const mode of ['state-omitted', 'changes-omitted']) {
  test(`a reloaded undone turn without file state (${mode}) never presents as applied and never flips card kind when read lands`, async (t) => {
    const view = await mountPane(t);
    view.holdReads = true;
    view.files = [
      { ...file('site/page.html'), state: 'reverted' },
      { ...file('src/a.ts'), state: 'reverted' },
    ];
    const linkedReply = { ...reply, text: 'Built [the page](site/page.html).' };
    const turnEnd =
      mode === 'state-omitted'
        ? {
            ...end,
            changes: {
              root: ROOT,
              files: [
                { path: 'site/page.html', status: 'M', additions: 2, deletions: 1 },
                { path: 'src/a.ts', status: 'M', additions: 2, deletions: 1 },
              ],
            },
          }
        : end;
    const frames = [];
    view.renderSync({
      items: [prompt, edit('e1', 'src/a.ts', 1_300), edit('e2', 'site/page.html', 1_350), linkedReply, turnEnd],
      busy: false,
    });
    frames.push(seen(view));
    assert.deepEqual(
      [...view.document.querySelectorAll('.turn-changes-file')].map((el) => el.dataset.reverted),
      ['unknown'],
      `${mode}: frame 1 never presents an unknown-state change row as applied`
    );
    assert.equal(
      view.document.querySelector('.transcript-visualize-tile')?.dataset.reverted,
      'unknown',
      `${mode}: frame 1 keeps linked file as a preview tile with unknown state`
    );
    assert.equal(
      view.document.querySelector('.transcript-visualize-tile .is-mark'),
      null,
      `${mode}: unknown state never stamps New`
    );
    await view.releaseReads();
    frames.push(seen(view));
    assert.deepEqual(
      [...view.document.querySelectorAll('.turn-changes-file')].map((el) => el.dataset.reverted),
      ['true'],
      `${mode}: read resolves change row to reverted in place`
    );
    assert.equal(
      view.document.querySelector('.transcript-visualize-tile')?.dataset.reverted,
      'true',
      `${mode}: read resolves preview tile to reverted in place`
    );
    assertEndDrawnOnce(
      frames,
      { band: false, footer: true, changes: '1', tiles: 1, tileStates: ['open'] },
      `reloaded undone turn (${mode})`
    );
  });
}

test('another device undoing a preview-only turn between snapshot and read never flips preview card into a changes card', async (t) => {
  const view = await mountPane(t);
  view.holdReads = true;
  view.files = [{ ...file('site/page.html'), status: 'A', state: 'reverted' }];
  const linkedReply = { ...reply, text: 'Created [the page](site/page.html).' };
  const snapshotEnd = {
    ...end,
    changes: {
      root: ROOT,
      files: [{ path: 'site/page.html', status: 'A', additions: 10, deletions: 0, state: 'applied' }],
    },
  };
  const frames = [];
  view.renderSync({ items: [prompt, edit('e1', 'site/page.html', 1_300), linkedReply, snapshotEnd], busy: false });
  frames.push(seen(view));
  assert.equal(view.document.querySelector('.transcript-visualize-tile .is-mark')?.textContent, 'New');
  assert.equal(view.card(), null, 'frame 1: preview-only turn has no changes card');

  await view.releaseReads();
  frames.push(seen(view));
  assert.equal(view.card(), null, 'after cross-device undo read: STILL no changes card (no kind flip)');
  const tile = view.document.querySelector('.transcript-visualize-tile');
  assert.equal(tile?.dataset.reverted, 'true', 'preview tile reflects reverted state');
  assert.equal(tile?.querySelector('.is-mark')?.textContent, 'Undone', 'New badge replaced by Undone');
  assert.equal(
    view.document.querySelector('.transcript-visualize-turn .turn-changes-state')?.textContent,
    'Undone',
    'preview card header shows Undone state'
  );
  const actionBtn = view.document.querySelector('.transcript-visualize-turn .turn-changes-action');
  assert.equal(actionBtn?.textContent, 'Reapply', 'preview card offers Reapply after cross-device undo');
  assert.equal(actionBtn?.disabled, false);
  assertEndDrawnOnce(
    frames,
    { band: false, footer: true, changes: null, tiles: 1, tileStates: ['open'] },
    'cross-device undo keeps preview card kind'
  );
});

test('a linked outsideTools file created during the turn never renders as a New preview and keeps its outside-file-tools marking from frame 1', async (t) => {
  const OUTSIDE_TOOLS_REASON = 'changed during this turn, outside file tools';
  const view = await mountPane(t);
  view.holdReads = true;
  view.files = [
    {
      ...file('site/page.html'),
      status: 'A',
      additions: 12,
      deletions: 0,
      outsideTools: true,
      revertable: false,
      reason: OUTSIDE_TOOLS_REASON,
    },
  ];
  const linkedReply = { ...reply, text: 'I see [site/page.html](site/page.html) in the workspace.' };
  const sealedEnd = {
    ...end,
    changes: {
      root: ROOT,
      files: [
        {
          path: 'site/page.html',
          status: 'A',
          additions: 12,
          deletions: 0,
          outsideTools: true,
          state: 'applied',
          reason: OUTSIDE_TOOLS_REASON,
        },
      ],
    },
  };
  const frames = [];
  view.renderSync({ items: [prompt, linkedReply, sealedEnd], busy: false });
  frames.push(seen(view));
  const rowFrame1 = view.document.querySelector('.turn-changes-file');
  assert.equal(rowFrame1?.dataset.outsideTools, 'true', 'frame 1 marks file as outsideTools');
  assert.equal(
    rowFrame1?.querySelector('.turn-review-revert')?.dataset.tooltip,
    'Reading this turn’s changes',
    'frame 1 waits on the read to say whether the core can undo the file'
  );
  await view.releaseReads();
  frames.push(seen(view));
  assert.equal(
    view.document.querySelector('.turn-changes-file .turn-review-revert')?.dataset.tooltip,
    OUTSIDE_TOOLS_REASON
  );
  assert.equal(view.card()?.querySelector('.turn-changes-action')?.disabled, true);
  assertEndDrawnOnce(
    frames,
    { band: false, footer: true, changes: '1', tiles: 0, tileStates: [] },
    'linked outsideTools file stays in changes list'
  );
});

test('a legacy shell-only turn (no turndone.changes) surfaces a zero-shift footer pill when getTurnChanges answers in view', async (t) => {
  const view = await mountPane(t);
  class Intersecting {
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  class Resized {
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  const prevIO = globalThis.IntersectionObserver;
  const prevRO = globalThis.ResizeObserver;
  globalThis.IntersectionObserver = Intersecting;
  globalThis.ResizeObserver = Resized;
  view.dom.window.IntersectionObserver = Intersecting;
  view.dom.window.ResizeObserver = Resized;
  t.after(() => {
    globalThis.IntersectionObserver = prevIO;
    globalThis.ResizeObserver = prevRO;
  });
  const box = (top, height) => ({ top, bottom: top + height, height, left: 0, right: 400, width: 400, x: 0, y: top });
  view.dom.window.HTMLElement.prototype.getBoundingClientRect = function getBoundingClientRect() {
    if (this.classList.contains('transcript')) return box(0, 500);
    if (this.classList.contains('transcript-virtual-row')) return box(100, 200);
    if (this.classList.contains('turn-changes-card')) return box(100, 40 * Number(this.dataset.fileCount));
    return box(0, 0);
  };
  view.holdReads = true;
  view.files = [file('build/out.js'), file('src/gen.ts')];
  const shellTool = {
    kind: 'tool',
    id: 'sh-legacy',
    name: 'shell',
    args: { command: 'npm run gen' },
    result: 'ok',
    status: 'done',
    startedAt: 1_100,
    completedAt: 1_200,
  };
  const items = [prompt, shellTool, reply, end];
  await view.render({ items, busy: false });
  const row = view.document.querySelector('[data-row-key="s1:a1"]');
  row.classList.add('transcript-virtual-row');
  row.parentElement.classList.add('transcript');
  row.parentElement.dataset.following = 'true';
  assert.equal(view.cards(), 0, 'frame 1: no card before read answers');
  assert.equal(view.document.querySelector('.turn-changes-footer-pill'), null, 'no pill before read answers');

  await view.releaseReads();
  assert.equal(view.cards(), 0, 'card does not pop in and shift the visible row');
  const pill = view.document.querySelector('.response-footer .turn-changes-footer-pill');
  assert.ok(pill, 'visible footer pill appears inside the existing response footer');
  assert.equal(pill.dataset.fileCount, '2');

  await act(async () => {
    pill.dispatchEvent(new view.dom.window.MouseEvent('click', { bubbles: true, cancelable: true }));
  });
  assert.equal(view.cards(), 1, 'clicking the footer pill reveals the full changes card');
  assert.equal(view.card()?.dataset.fileCount, '2');
  assert.equal(view.document.querySelector('.turn-changes-footer-pill'), null, 'pill clears once revealed');
});

test("the core's read fills in the counts of the card the turn's writes drew, its rows in the same order", async (t) => {
  const view = await mountPane(t);
  view.holdReads = true;
  // The core lists the files under the root by path, with counts of its own.
  view.files = [
    { ...file('src/a.ts'), additions: 7, deletions: 4 },
    { ...file('src/b.ts'), additions: 9, deletions: 0 },
  ];
  // The turn wrote b.ts before a.ts.
  const items = [prompt, edit('w1', 'src/b.ts', 1_300), edit('w2', 'src/a.ts', 1_350), reply, end];
  const rows = () =>
    [...view.document.querySelectorAll('.turn-changes-file')].map((row) => [
      row.querySelector('.turn-changes-base')?.textContent,
      row.querySelector('.turn-changes-file-main i')?.textContent ?? '',
    ]);
  await view.render({ items, busy: false });
  const drawn = rows();
  await view.releaseReads();
  assert.deepEqual(
    drawn.map(([name]) => name),
    ['a.ts', 'b.ts'],
    'from its writes, in the order the core lists'
  );
  assert.deepEqual(rows(), [
    ['a.ts', '+7'],
    ['b.ts', '+9'],
  ]);
});
