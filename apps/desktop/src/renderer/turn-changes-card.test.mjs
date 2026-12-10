import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { easedAt, installHeightMotion } from './test-support/height-motion.mjs';
import { TurnChangesCard, TurnChangesContext, TurnChangesUndo, TurnRowsContext } from './TurnChangesCard.tsx';
import { MessageUndoProvider } from './message-undo.tsx';
import {
  allChangesVisualized,
  recordedTurnChanges,
  resetTurnChangesCache,
  unvisualizedChanges,
} from './turn-changes-model.ts';
import { useSessionDiffTurnTarget } from './session-diff-focus.ts';
import { _runIdleReclaimForTest } from './idle-reclaim.ts';

const h = React.createElement;
const ROOT = 'C:/Project/app';

const file = (path, extra = {}) => ({
  path,
  status: 'M',
  additions: 3,
  deletions: 1,
  state: 'applied',
  revertable: true,
  ...extra,
});
const ready = (files, extra = {}) => ({
  status: 'ready',
  checkpointId: 'cp',
  revision: 7,
  root: ROOT,
  files,
  canUndo: true,
  canReapply: false,
  ...extra,
});

/** Mounts one card. `reply(request)` answers every capability call. `settled: false` leaves the clock to the case. */
async function mountCard(
  t,
  {
    reply,
    surface = {},
    turnChanges = {},
    framed = false,
    visualized,
    undo = false,
    rows,
    settled = true,
    pendingUndo = null,
  }
) {
  resetTurnChangesCache();
  const { dom, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent'],
    rootId: 'root',
  });
  const calls = [];
  const toasts = [];
  dom.window.addEventListener('mixdog:desktop-toast', (event) => toasts.push(event.detail));
  dom.window.mixdogDesktop = {
    invokeCapability: async (request) => {
      calls.push(request);
      const value = await reply(request, calls);
      if (value instanceof Error) throw value;
      return { value };
    },
  };
  const opened = [];
  const diffOpened = [];
  const requests = [];
  function RequestProbe() {
    const request = useSessionDiffTurnTarget('s1');
    requests.push(request ? request.path : null);
    return null;
  }
  const value = {
    sessionId: 's1',
    busy: false,
    turnRunning: false,
    onOpenSessionDiff: () => diffOpened.push(true),
    onOpenFile: (project, rel, line, accessToken) =>
      opened.push(accessToken !== undefined || line !== undefined ? [project, rel, line, accessToken] : [project, rel]),
    ...surface,
  };
  const ref = { checkpointId: 'cp', boundary: 'done-1', trailing: false, ...turnChanges };
  const cardUnder = (turnChangesRef) => {
    if (undo) return h(TurnChangesUndo, { turnChanges: turnChangesRef, visualized });
    if (!framed) return h(TurnChangesCard, { turnChanges: turnChangesRef, visualized });
    return h(TurnChangesCard, {
      turnChanges: turnChangesRef,
      visualized,
      frame: (card) => h('div', { className: 'frame' }, card),
    });
  };
  const render = (nextValue = value, nextRef = ref) =>
    act(async () => {
      root.render(
        h(
          MessageUndoProvider,
          { steer: null, sessionId: 's1', pendingUndo, enabled: false },
          h(
            TurnRowsContext.Provider,
            { value: rows ? () => rows : null },
            h(TurnChangesContext.Provider, { value: nextValue }, cardUnder(nextRef), h(RequestProbe))
          )
        )
      );
    });
  await render();
  if (settled) await settle();
  const q = (selector) => document.querySelector(selector);
  const qa = (selector) => [...document.querySelectorAll(selector)];
  const click = (node, init = {}) =>
    act(async () => {
      node.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, ...init }));
    });
  return { dom, document, calls, toasts, opened, diffOpened, requests, q, qa, click, render, value, ref };
}

const settle = (ms = 20) => act(async () => new Promise((resolve) => setTimeout(resolve, ms)));

test('none and missing replies render no card', async (t) => {
  for (const status of ['none', 'missing']) {
    await t.test(status, async (t) => {
      const view = await mountCard(t, { reply: () => ({ ...ready([]), status }) });
      assert.equal(view.q('.turn-changes-card'), null);
      assert.deepEqual(view.calls[0].args, [{ checkpointId: 'cp' }]);
      assert.equal(view.calls[0].capability, 'getTurnChanges');
      assert.equal(view.calls[0].sessionId, 's1');
    });
  }
});

test('agent mode: the same card, seated by its frame only when it shows', async (t) => {
  await t.test('the coding card, framed', async (t) => {
    const two = await mountCard(t, { framed: true, reply: () => ready([file('a.ts'), file('src/b.ts')]) });
    const card = two.q('.frame > .turn-changes-card');
    assert.ok(card);
    assert.equal(card.dataset.fileCount, '2');
    assert.equal(two.qa('.turn-changes-file').length, 2, 'the same file rows');
    assert.ok(card.querySelector('.turn-changes-view'), 'the same View changes action');
    await two.click(card.querySelector('.turn-changes-view'));
    assert.deepEqual(two.diffOpened, [true]);
  });
  await t.test('while its turn runs: no card, no frame', async (t) => {
    const running = await mountCard(t, {
      framed: true,
      reply: () => ready([file('a.ts')]),
      surface: { turnRunning: true },
      turnChanges: { trailing: true },
    });
    assert.equal(running.q('.frame'), null);
  });
  await t.test('nothing changed: no card, no frame', async (t) => {
    const none = await mountCard(t, { framed: true, reply: () => ready([]) });
    assert.equal(none.q('.frame'), null);
  });
});

// A changes read never blocks session reveal (no `data-transcript-pending` marker): frame 1 draws from `turndone.changes`
// or the turn's own records, and a late read adopts in place when height matches or surfaces an inline control.
test('an unread card never marks its row pending for reveal, and takes its reply when it lands', async (t) => {
  const pending = '[data-transcript-pending]';
  await t.test('a read in flight: not pending, then the card in its place', async (t) => {
    let answer;
    const view = await mountCard(t, { reply: () => new Promise((resolve) => (answer = resolve)) });
    assert.equal(view.q(pending), null, 'an unanswered read never blocks session reveal');
    assert.equal(view.q('.turn-changes-card'), null);
    await act(async () => answer(ready([file('mixdog-community-state.json', { additions: 1, deletions: 1 })])));
    await settle();
    assert.equal(view.q(pending), null);
    assert.ok(view.q('.turn-changes-card'));
  });
  await t.test('a cached reply paints the card in the first render', async (t) => {
    const first = await mountCard(t, { reply: () => ready([file('a.ts')]) });
    assert.ok(first.q('.turn-changes-card'));
    await first.render(first.value, { ...first.ref, checkpointId: 'other' });
    await first.render();
    assert.equal(first.q(pending), null, 'a remount on a cached reply is never pending');
    assert.ok(first.q('.turn-changes-card'));
  });
  await t.test('an idle reclaim keeps the replies a revisit paints from', async (t) => {
    const first = await mountCard(t, { reply: () => ready([file('a.ts')]) });
    const reads = first.calls.length;
    _runIdleReclaimForTest();
    await first.render(first.value, { ...first.ref, checkpointId: 'other' });
    await first.render();
    assert.equal(first.q(pending), null, 'the revisited row is not held for a read');
    assert.ok(first.q('.turn-changes-card'));
    assert.equal(first.calls.filter((call) => call.args[0].checkpointId === 'cp').length, reads);
  });
  for (const [name, reply] of [
    ['no change', () => ready([])],
    ['a failed read', () => new Error('offline')],
    ['a turn still recording', () => ({ ...ready([]), status: 'pending' })],
  ]) {
    await t.test(`${name}: the row is not left pending`, async (t) => {
      const view = await mountCard(t, { reply });
      assert.equal(view.q(pending), null);
      assert.equal(view.q('.turn-changes-card'), null);
    });
  }
  await t.test('a running turn is not read, so not pending', async (t) => {
    const view = await mountCard(t, {
      reply: () => new Promise(() => {}),
      surface: { turnRunning: true },
      turnChanges: { trailing: true },
    });
    assert.equal(view.q(pending), null);
  });
});

test('a visualized file is its visualize card, not a diff row', async (t) => {
  const absolute = `${ROOT}/design/mockups/app-skins/index.html`;
  await t.test('every file visualized: no changes card', async (t) => {
    const view = await mountCard(t, {
      reply: () => ready([file('design/mockups/app-skins/index.html')]),
      visualized: [absolute],
    });
    assert.equal(view.q('.turn-changes-card'), null);
  });
  await t.test('some visualized: the card lists only the rest, Undo still undoes the whole turn', async (t) => {
    const view = await mountCard(t, {
      reply: () =>
        ready([file('design/mockups/app-skins/index.html', { additions: 9, deletions: 0 }), file('src/b.ts')]),
      visualized: ['design/mockups/app-skins/index.html'],
    });
    const card = view.q('.turn-changes-card');
    assert.equal(card.dataset.fileCount, '1');
    assert.deepEqual(
      view.qa('.turn-changes-base').map((node) => node.textContent),
      ['b.ts']
    );
    assert.equal(view.q('.turn-changes-title strong').textContent, '1 file changed');
    assert.match(view.q('.turn-changes-title .diff-stats').textContent, /\+3/);
    await view.click(view.q('.turn-changes-action'));
    await settle();
    assert.deepEqual(view.calls.find((call) => call.capability === 'revertTurnChanges').args, ['cp', null, 7]);
  });
  await t.test('nothing visualized: the whole list, as before', async (t) => {
    const view = await mountCard(t, { reply: () => ready([file('a.ts'), file('b.ts')]), visualized: [] });
    assert.equal(view.q('.turn-changes-card').dataset.fileCount, '2');
  });
  await t.test('a same-named file in another folder is still listed (no suffix matching)', async (t) => {
    const view = await mountCard(t, {
      reply: () => ready([file('index.html'), file('site/index.html')]),
      visualized: [`${ROOT}/index.html`],
    });
    assert.equal(view.q('.turn-changes-card').dataset.fileCount, '1');
    assert.match(view.q('.turn-changes-card').textContent, /site\//);
  });
});

test('a visualized target names the changed file by its full path, not its tail', () => {
  const files = [file('index.html'), file('site/index.html'), file('src/a.ts')];
  const names = (visualized, root = ROOT) => unvisualizedChanges(files, visualized, root).map((f) => f.path);
  assert.deepEqual(names(['index.html']), ['site/index.html', 'src/a.ts']);
  assert.deepEqual(names([`${ROOT}/index.html`]), ['site/index.html', 'src/a.ts']);
  assert.deepEqual(names([`${ROOT}/site/index.html`]), ['index.html', 'src/a.ts']);
  assert.deepEqual(names(['site/index.html']), ['index.html', 'src/a.ts']);
  // A target outside the root is no changed file of the root.
  assert.deepEqual(names(['C:/other/index.html']), ['index.html', 'site/index.html', 'src/a.ts']);
  // Separators, `./`, `..` and drive-letter case are not identity.
  assert.deepEqual(names(['.\\site\\..\\index.html']), ['site/index.html', 'src/a.ts']);
  assert.deepEqual(names(['c:\\project\\APP\\Src\\a.ts']), ['index.html', 'site/index.html']);
  // An outside file is recorded absolute.
  assert.deepEqual(
    unvisualizedChanges([file('D:/x/index.html'), file('index.html')], ['d:\\X\\INDEX.html'], ROOT).map((f) => f.path),
    ['index.html']
  );
  assert.equal(allChangesVisualized(files, ['index.html', 'site/index.html', 'src/a.ts'], ROOT), true);
  assert.equal(allChangesVisualized(files, ['index.html'], ROOT), false);
});

test('every file visualized: the visualize card carries the whole-turn Undo', async (t) => {
  await t.test('all shown: Undo here, then Reapply', async (t) => {
    const reply = (request) =>
      request.capability === 'revertTurnChanges'
        ? ready([file('site/a.html', { state: 'reverted' })], { revision: 8, canUndo: false, canReapply: true })
        : ready([file('site/a.html')]);
    const view = await mountCard(t, { reply, undo: true, visualized: ['site/a.html'] });
    assert.equal(view.q('.turn-changes-card'), null);
    assert.equal(view.q('.turn-changes-action').textContent, 'Undo');
    await view.click(view.q('.turn-changes-action'));
    await settle();
    assert.deepEqual(view.calls.find((call) => call.capability === 'revertTurnChanges').args, ['cp', null, 7]);
    assert.equal(view.q('.turn-changes-action').textContent, 'Reapply');
  });
  await t.test('a file the cards did not show keeps Undo on the changes card instead', async (t) => {
    const view = await mountCard(t, {
      reply: () => ready([file('site/a.html'), file('b.ts')]),
      undo: true,
      visualized: ['site/a.html'],
    });
    assert.equal(view.q('.turn-changes-action'), null);
  });
});

test('pending retries with backoff and only then renders', async (t) => {
  const view = await mountCard(t, {
    reply: (_request, calls) => (calls.length === 1 ? { ...ready([]), status: 'pending' } : ready([file('a.ts')])),
  });
  assert.equal(view.q('.turn-changes-card'), null);
  assert.equal(view.calls.length, 1);
  await settle(500);
  assert.equal(view.calls.length, 2);
  assert.ok(view.q('.turn-changes-card'));
});

test('a running trailing turn shows no card and does not fetch', async (t) => {
  const view = await mountCard(t, {
    reply: () => ready([file('a.ts')]),
    surface: { turnRunning: true },
    turnChanges: { trailing: true },
  });
  assert.equal(view.q('.turn-changes-card'), null);
  assert.equal(view.calls.length, 0);
  // An earlier turn's card stays visible while a newer turn runs.
  await view.render({ ...view.value, turnRunning: true }, { ...view.ref, trailing: false });
  await settle();
  assert.ok(view.q('.turn-changes-card'));
});

test('one file: count title on one line, its row, and the whole-turn Undo in the header', async (t) => {
  const view = await mountCard(t, {
    reply: (request) =>
      request.capability === 'revertTurnChanges'
        ? ready([file('src/deep/TurnReview.tsx', { additions: 2, deletions: 2, state: 'reverted' })], {
            revision: 8,
            canUndo: false,
            canReapply: true,
          })
        : ready([file('src/deep/TurnReview.tsx', { additions: 2, deletions: 2 })]),
  });
  assert.equal(view.q('.turn-changes-title strong').textContent, '1 file changed');
  assert.match(view.q('.turn-changes-title .diff-stats').textContent, /\+2.*\u22122/);
  assert.equal(view.q('.turn-changes-sub-hover'), null);
  const rows = view.qa('.turn-changes-file');
  assert.equal(rows.length, 1);
  assert.equal(rows[0].querySelector('.turn-changes-base').textContent, 'TurnReview.tsx');
  assert.equal(rows[0].querySelector('.turn-changes-dir'), null, 'inside the project: no location hint');
  assert.equal(view.q('.turn-changes-trail .turn-changes-action').textContent, 'Undo');
  // Whole-turn Undo, without a confirm step.
  await view.click(view.q('.turn-changes-action'));
  await settle();
  assert.deepEqual(view.calls.find((call) => call.capability === 'revertTurnChanges').args, ['cp', null, 7]);
  assert.equal(view.q('.turn-changes-action').textContent, 'Reapply');
  assert.equal(view.q('.turn-review-confirm'), null);
  assert.equal(view.q('.turn-changes-file').dataset.reverted, 'true');
  // Header click opens the session diff on the whole diff; Ctrl+click on the row opens the file.
  await view.click(view.q('.turn-changes-summary'));
  assert.equal(view.diffOpened.length, 1);
  assert.equal(view.requests.at(-1), '');
  await view.click(view.q('.turn-changes-file-main'), { ctrlKey: true });
  assert.deepEqual(view.opened, [[ROOT, 'src/deep/TurnReview.tsx']]);
  assert.equal(view.diffOpened.length, 1);
});

test('rows show a file icon and name, per-file counts without zeros, and no directory inside the project', async (t) => {
  const view = await mountCard(t, {
    reply: () => ready([file('apps/x/A.tsx'), file('apps/x/B.tsx'), file('C.md', { additions: 41, deletions: 0 })]),
  });
  assert.equal(view.q('.turn-changes-title strong').textContent, '3 files changed');
  assert.match(view.q('.turn-changes-title .diff-stats').textContent, /\+47.*\u22122/);
  const rows = view.qa('.turn-changes-file');
  assert.equal(rows.length, 3);
  assert.equal(rows[0].querySelector('.turn-changes-base').textContent, 'A.tsx');
  assert.ok(rows[0].querySelector('.seti-icon'));
  assert.equal(rows[2].querySelector('.diff-stats').textContent, '+41');
  assert.equal(view.q('.turn-changes-more'), null);
  assert.ok(view.q('.turn-changes-action'));
});

test('a file outside the project shows its name only, with the full path in the tooltip', async (t) => {
  const dir = 'C:/Users/someone/AppData/Local/Temp/a-rather-long-folder-name';
  const view = await mountCard(t, { reply: () => ready([file('src/a.ts'), file(`${dir}/outside-note.txt`)]) });
  const [, outside] = view.qa('.turn-changes-file');
  assert.equal(outside.querySelector('.turn-changes-base').textContent, 'outside-note.txt');
  assert.equal(outside.querySelector('.turn-changes-prefix'), null);
  assert.equal(outside.querySelector('.turn-changes-file-main').title, `${dir}/outside-note.txt`);
});
test('four or more files show three rows and a Show more / Collapse toggle', async (t) => {
  const view = await mountCard(t, {
    reply: () => ready(['a', 'b', 'c', 'd', 'e'].map((name) => file(`src/${name}.ts`))),
  });
  assert.equal(view.qa('.turn-changes-file').length, 3);
  const more = view.q('.turn-changes-more');
  assert.equal(more.textContent, 'Show 2 more files');
  assert.equal(more.getAttribute('aria-expanded'), 'false');
  await view.click(more);
  assert.equal(view.qa('.turn-changes-file').length, 5);
  assert.equal(view.q('.turn-changes-more').textContent, 'Collapse files');
  await view.click(view.q('.turn-changes-more'));
  assert.equal(view.qa('.turn-changes-file').length, 3);
});

test('showing the rest of the files eases the card open to them; folding them back eases it shut', async (t) => {
  const view = await mountCard(t, {
    reply: () => ready(['a', 'b', 'c', 'd', 'e'].map((name) => file(`src/${name}.ts`))),
  });
  // A file row and the toggle's row are 36px each.
  const motion = installHeightMotion(view.dom.window, (element) =>
    element.classList.contains('turn-changes-file') || element.classList.contains('turn-changes-more-row')
      ? 36
      : undefined
  );
  t.after(() => motion.restore());
  const list = () => motion.heightOf(view.q('.turn-changes-files'));
  assert.equal(list(), 4 * 36);
  await view.click(view.q('.turn-changes-more'));
  assert.equal(view.qa('.turn-changes-file').length, 5, 'the rows show at once');
  assert.equal(list(), 4 * 36, 'from the height the list had');
  await act(async () => motion.frame(90));
  assert.ok(Math.abs(list() - easedAt(4 * 36, 6 * 36, 90)) < 0.01, 'halfway it is where the curve puts it');
  await act(async () => motion.frame(90));
  assert.equal(list(), 6 * 36);
  await view.click(view.q('.turn-changes-more'));
  await act(async () => motion.frame(60));
  assert.ok(Math.abs(list() - easedAt(6 * 36, 4 * 36, 60)) < 0.01, 'folding back eases too');
  await act(async () => motion.frame(120));
  assert.equal(list(), 4 * 36);
  assert.equal(motion.queued(), 0);
});

test('Show more files pressed from the keyboard stays in view while the rows ease open and shut', async (t) => {
  const view = await mountCard(t, {
    reply: () => ready(['a', 'b', 'c', 'd', 'e'].map((name) => file(`src/${name}.ts`))),
  });
  const motion = installHeightMotion(view.dom.window, (element) =>
    element.classList.contains('turn-changes-file') || element.classList.contains('turn-changes-more-row')
      ? 36
      : undefined
  );
  t.after(() => motion.restore());
  /** Whether the toggle stands inside every box that cuts what overflows it while it moves. */
  const toggleShown = () => {
    const toggle = view.q('.turn-changes-more');
    const top = motion.topOf(toggle);
    const bottom = top + motion.heightOf(toggle);
    for (let box = toggle.parentElement; box; box = box.parentElement) {
      if (!box.hasAttribute?.('data-disclosure-animating')) continue;
      const boxTop = motion.topOf(box);
      if (top < boxTop || bottom > boxTop + motion.heightOf(box)) return false;
    }
    return true;
  };
  for (const elapsed of [0, 45, 90, 180]) {
    if (elapsed === 0) {
      view.q('.turn-changes-more').focus();
      await act(async () => view.q('.turn-changes-more').click());
    } else await act(async () => motion.frame(45));
    assert.equal(view.document.activeElement, view.q('.turn-changes-more'), 'the toggle keeps the focus');
    assert.ok(toggleShown(), `opening, at ${elapsed}ms the focused toggle is in view`);
  }
  for (const elapsed of [0, 90, 180]) {
    if (elapsed === 0) await act(async () => view.q('.turn-changes-more').click());
    else await act(async () => motion.frame(90));
    assert.ok(toggleShown(), `shutting, at ${elapsed}ms the focused toggle is in view`);
  }
});

test('four files offer "Show 1 more file"', async (t) => {
  const view = await mountCard(t, { reply: () => ready(['a', 'b', 'c', 'd'].map((name) => file(`${name}.ts`))) });
  assert.equal(view.q('.turn-changes-more').textContent, 'Show 1 more file');
});

test('row click focuses the file in the session diff; Ctrl/Cmd+click opens it', async (t) => {
  const view = await mountCard(t, { reply: () => ready([file('src/a.ts'), file('src/b.ts', { status: 'D' })]) });
  const mains = view.qa('.turn-changes-file-main');
  await view.click(mains[0]);
  assert.equal(view.requests.at(-1), 'src/a.ts');
  assert.equal(view.diffOpened.length, 1);
  await view.click(mains[0], { metaKey: true });
  assert.deepEqual(view.opened, [[ROOT, 'src/a.ts']]);
  // A file the turn deleted does not exist to open.
  await view.click(mains[1], { ctrlKey: true });
  assert.deepEqual(view.opened, [[ROOT, 'src/a.ts']]);
  // The header opens the pane without targeting a file.
  await view.click(view.q('.turn-changes-summary'));
  assert.equal(view.requests.at(-1), '', 'View changes asks for the all-files list, not a cancellation');
  assert.equal(view.diffOpened.length, 2);
});

test('a file click and View changes open the card’s turn, not the Changes source', async (t) => {
  const view = await mountCard(t, { reply: () => ready([file('x.txt')]) });
  await view.click(view.q('.turn-changes-file-main'));
  const { pendingSessionDiffFileRequest, sessionDiffTurnTarget } = await import('./session-diff-focus.ts');
  assert.equal(sessionDiffTurnTarget('s1').checkpointId, 'cp');
  assert.equal(sessionDiffTurnTarget('s1').boundary, 'done-1', 'the pane reads the record the card read');
  assert.equal(sessionDiffTurnTarget('s1').path, 'x.txt');
  assert.equal(sessionDiffTurnTarget('s1').cwd, undefined, 'the path is the record’s own');
  await view.click(view.q('.turn-changes-view'));
  assert.equal(sessionDiffTurnTarget('s1').checkpointId, 'cp');
  assert.equal(sessionDiffTurnTarget('s1').path, '');
  assert.equal(pendingSessionDiffFileRequest('s1'), null, 'nothing is asked of the source');
});

test('Undo reverts the whole turn, then the header offers Reapply', async (t) => {
  const view = await mountCard(t, {
    reply: (request) => {
      if (request.capability === 'revertTurnChanges') {
        return ready([file('a.ts', { state: 'reverted' }), file('b.ts', { state: 'reverted' })], {
          revision: 8,
          canUndo: false,
          canReapply: true,
        });
      }
      if (request.capability === 'reapplyTurnChanges') return ready([file('a.ts'), file('b.ts')], { revision: 9 });
      return ready([file('a.ts'), file('b.ts')]);
    },
  });
  const action = view.q('.turn-changes-action');
  assert.equal(action.textContent, 'Undo');
  assert.equal(action.disabled, false);
  await view.click(action);
  await settle();
  const revert = view.calls.find((call) => call.capability === 'revertTurnChanges');
  assert.deepEqual(revert.args, ['cp', null, 7]);
  assert.equal(revert.sessionId, 's1');
  assert.equal(view.q('.turn-changes-action').textContent, 'Reapply');
  assert.deepEqual(
    view.qa('.turn-changes-file').map((row) => row.dataset.reverted),
    ['true', 'true']
  );
  assert.equal(view.q('.turn-changes-result .turn-changes-line-row > span').textContent, 'Changes undone');
  assert.deepEqual(view.toasts, [], 'the card says it in its own line');
  await view.click(view.q('.turn-changes-action'));
  await settle();
  const reapply = view.calls.find((call) => call.capability === 'reapplyTurnChanges');
  assert.deepEqual(reapply.args, ['cp', null, 8]);
  assert.equal(view.q('.turn-changes-action').textContent, 'Undo');
});

test('a row a shell command changed is reverted from its row when the core can undo it', async (t) => {
  const shell = { outsideTools: true, status: 'D', reason: 'changed during this turn, outside file tools' };
  const view = await mountCard(t, {
    reply: (request) =>
      request.capability === 'revertTurnChanges'
        ? ready([file('src/a.ts'), file('build/old.js', { ...shell, state: 'reverted' })], { revision: 8 })
        : ready([file('src/a.ts'), file('build/old.js', shell)]),
  });
  const trigger = view.q('[aria-label="Revert build/old.js"]');
  assert.equal(trigger.disabled, false);
  assert.equal(trigger.dataset.tooltip, 'Revert file to turn start');
  await view.click(trigger);
  await view.click(view.q('[aria-label="Confirm revert of build/old.js"]'));
  await settle();
  assert.deepEqual(view.calls.find((call) => call.capability === 'revertTurnChanges').args, ['cp', 'build/old.js', 7]);
  assert.ok(view.q('[aria-label="Reapply build/old.js"]'), 'the undone shell row offers its reapply');
});

test('a partial undo names the files it left alone behind a toggle, and what undo never covers', async (t) => {
  const view = await mountCard(t, {
    reply: (request) =>
      request.capability === 'revertTurnChanges'
        ? ready([file('a.ts', { state: 'reverted' }), file('b.ts'), file('gen/big.bin')], {
            revision: 8,
            canReapply: true,
            undoResult: {
              status: 'partial',
              outcomes: [
                { path: 'a.ts', status: 'restored_in_place', exactness: 'exact_raw' },
                {
                  path: 'b.ts',
                  status: 'left_untouched_changed_after_turn',
                  earlierVersionAvailable: true,
                  detail: 'recreated after the turn',
                },
                { path: 'gen/big.bin', status: 'left_untouched_over_budget' },
              ],
              notCoveredScopes: ['ignored_files', 'background_changes_after_seal'],
            },
          })
        : ready([file('a.ts'), file('b.ts'), file('gen/big.bin')]),
  });
  await view.click(view.q('.turn-changes-action'));
  await settle();
  const line = view.q('.turn-changes-result');
  assert.equal(line.dataset.tone, 'warn');
  assert.equal(line.querySelector('.turn-changes-line-row > span').textContent, 'Partly undone · 2 files left alone');
  assert.equal(line.querySelector('.turn-changes-result-files'), null, 'the list waits behind its toggle');
  assert.equal(line.querySelector('.turn-changes-result-scope'), null, 'the scopes wait behind it too');
  await view.click(line.querySelector('[aria-expanded]'));
  assert.deepEqual(
    view.qa('.turn-changes-result-files li').map((item) => [
      item.querySelector('.turn-changes-result-path').textContent,
      item.querySelector('.turn-changes-result-reason').textContent,
    ]),
    [
      ['b.ts', 'changed after this turn'],
      ['gen/big.bin', 'too large to keep for undo'],
    ]
  );
  assert.deepEqual(
    view.qa('.turn-changes-result-detail').map((node) => node.textContent),
    ['recreated after the turn'],
    'the core’s own detail beside the reason it gave no code for'
  );
  const scope = view.q('.turn-changes-result-files + .turn-changes-result-scope');
  assert.equal(scope?.textContent, 'Not covered by undo: ignored files, changes after the turn ended', 'under the list');
  assert.deepEqual(view.toasts, []);
  await view.click(view.q('.turn-changes-result .turn-changes-line-close'));
  assert.equal(view.q('.turn-changes-result'), null);
});

test('an undo answered after its card is gone still tells its outcome in a toast', async (t) => {
  let answer;
  const view = await mountCard(t, {
    reply: (request) =>
      request.capability === 'revertTurnChanges'
        ? new Promise((resolve) => {
            answer = resolve;
          })
        : ready([file('a.ts'), file('b.ts')]),
  });
  await view.click(view.q('.turn-changes-action'));
  await view.render(view.value, { ...view.ref, checkpointId: 'other' });
  await settle();
  await act(async () =>
    answer(
      ready([file('a.ts', { state: 'reverted' }), file('b.ts')], {
        revision: 8,
        undoResult: {
          status: 'partial',
          outcomes: [
            { path: 'a.ts', status: 'restored_in_place' },
            { path: 'b.ts', status: 'left_untouched_changed_after_turn' },
          ],
          notCoveredScopes: [],
        },
      })
    )
  );
  await settle();
  assert.deepEqual(
    view.toasts.map((toast) => [toast.text, toast.tone]),
    [['Partly undone · 1 file left alone: b.ts (changed after this turn)', 'warn']]
  );
});

test('a complete undo is its one line, with no scopes and nothing to expand', async (t) => {
  const view = await mountCard(t, {
    reply: (request) =>
      request.capability === 'revertTurnChanges'
        ? ready([file('a.ts', { state: 'reverted' })], {
            revision: 8,
            canUndo: false,
            canReapply: true,
            undoResult: {
              status: 'complete',
              outcomes: [{ path: 'a.ts', status: 'restored_in_place' }],
              notCoveredScopes: ['ignored_files', 'git_directory'],
            },
          })
        : ready([file('a.ts')]),
  });
  await view.click(view.q('.turn-changes-action'));
  await settle();
  const line = view.q('.turn-changes-result');
  assert.equal(line.textContent, 'Changes undone');
  assert.equal(line.querySelector('[aria-expanded]'), null);
  assert.equal(line.dataset.tone, undefined);
});

test('on the visualize card, an undo that left files alone says so in a warning toast', async (t) => {
  const view = await mountCard(t, {
    reply: (request) =>
      request.capability === 'revertTurnChanges'
        ? ready([file('site/a.html')], {
            revision: 8,
            canUndo: true,
            undoResult: {
              status: 'unchanged',
              outcomes: [{ path: 'site/a.html', status: 'left_untouched_conflict' }],
              notCoveredScopes: ['ignored_files'],
            },
          })
        : ready([file('site/a.html')]),
    undo: true,
    visualized: ['site/a.html'],
  });
  await view.click(view.q('.turn-changes-action'));
  await settle();
  assert.deepEqual(
    view.toasts.map((toast) => [toast.text, toast.tone]),
    [['Nothing undone · 1 file left alone: site/a.html (conflicts with a later change)', 'warn']]
  );
});

test('Undo is disabled with the runtime reason', async (t) => {
  const view = await mountCard(t, {
    reply: () =>
      ready([file('a.ts'), file('b.ts')], { canUndo: false, canReapply: false, reason: 'Files changed since' }),
  });
  const action = view.q('.turn-changes-action');
  assert.equal(action.textContent, 'Undo');
  assert.equal(action.disabled, true);
  assert.equal(action.dataset.tooltip, 'Files changed since');
});

test('every action is disabled while the session is busy', async (t) => {
  const busy = await mountCard(t, { reply: () => ready([file('a.ts'), file('b.ts')]), surface: { busy: true } });
  assert.equal(busy.q('.turn-changes-action').disabled, true);
  assert.equal(busy.q('.turn-changes-action').dataset.tooltip, 'Unavailable while the session is busy');
  for (const button of busy.qa('.turn-changes-file .turn-review-revert')) assert.equal(button.disabled, true);
});

test('a refused mutation shows one line in the card, the runtime text behind details', async (t) => {
  const view = await mountCard(t, {
    reply: (request) =>
      request.capability === 'revertTurnChanges' ? new Error('Worktree moved on') : ready([file('a.ts'), file('b.ts')]),
  });
  await view.click(view.q('.turn-changes-action'));
  await settle();
  assert.equal(view.q('.turn-changes-line-row > span').textContent, 'Couldn’t undo');
  assert.equal(view.q('.turn-changes-line-detail'), null, 'the runtime text waits behind details');
  await view.click(view.q('.turn-changes-line [aria-expanded]'));
  assert.match(view.q('.turn-changes-line-detail').textContent, /Worktree moved on/);
  assert.equal(view.q('.turn-changes-action').disabled, false);
});

test('a refusal the runtime names by its cause reads as that cause; a rare cause keeps the plain line', async (t) => {
  const refused = (code, message) => Object.assign(new Error(message), { code });
  const cases = [
    ['revertTurnChanges', 'changedAfterTurn', 'Couldn’t undo · a file changed after this turn'],
    ['revertTurnChanges', 'stateWriteFailed', 'Couldn’t undo'],
  ];
  for (const [capability, code, line] of cases) {
    await t.test(code, async (t) => {
      const message = `undo failed; the worktree was not changed (${code})`;
      const view = await mountCard(t, {
        reply: (request) =>
          request.capability === capability ? refused(code, message) : ready([file('a.ts'), file('b.ts')]),
      });
      await view.click(view.q('.turn-changes-action'));
      await settle();
      assert.equal(view.q('.turn-changes-line-row > span').textContent, line);
      await view.click(view.q('.turn-changes-line [aria-expanded]'));
      assert.equal(view.q('.turn-changes-line-detail').textContent, message);
    });
  }
  const reapply = await mountCard(t, {
    reply: (request) =>
      request.capability === 'reapplyTurnChanges'
        ? refused('fileAlreadyExists', 'reapply failed')
        : ready([file('a.ts', { state: 'reverted' })], { canUndo: false, canReapply: true }),
  });
  await reapply.click(reapply.q('.turn-changes-action'));
  await settle();
  assert.equal(reapply.q('.turn-changes-line-row > span').textContent, 'Couldn’t reapply · a file already exists');
});

test('while a message undo runs the card says so and its actions wait', async (t) => {
  const view = await mountCard(t, {
    reply: () => ready([file('a.ts'), file('b.ts')]),
    pendingUndo: { opId: 'op-1', position: 'pos-1', mode: 'conversationAndFiles', phase: 'stopping' },
  });
  assert.equal(view.q('.turn-changes-line').textContent, 'Unavailable while undoing');
  assert.equal(view.q('.turn-changes-action').disabled, true);
  for (const button of view.qa('.turn-changes-file .turn-review-revert')) assert.equal(button.disabled, true);
});

test('an undone file and an undone turn say so beside their reapply', async (t) => {
  const view = await mountCard(t, {
    reply: () => ready([file('a.ts', { state: 'reverted' }), file('b.ts')], { canReapply: true }),
  });
  assert.equal(view.q('.turn-changes-trail .turn-changes-state').textContent, '1 undone');
  assert.equal(view.qa('.turn-changes-file')[0].querySelector('.turn-changes-state').textContent, 'Undone');
  assert.equal(view.qa('.turn-changes-file')[1].querySelector('.turn-changes-state'), null);
});

test('a mutation refused for a stale revision rereads the checkpoint so a retry succeeds', async (t) => {
  // Another client already undid b.ts: the runtime is at revision 9.
  let revision = 7;
  const view = await mountCard(t, {
    reply: (request) => {
      if (request.capability === 'revertTurnChanges') {
        if (request.args[2] !== revision) return new Error('turn changes changed; refresh');
        return ready([file('a.ts', { state: 'reverted' }), file('b.ts', { state: 'reverted' })], {
          revision: revision + 1,
          canUndo: false,
          canReapply: true,
        });
      }
      return ready([file('a.ts'), file('b.ts', { state: revision > 7 ? 'reverted' : 'applied' })], { revision });
    },
  });
  revision = 9;
  await view.click(view.q('.turn-changes-action'));
  await settle();
  const reads = view.calls.filter((call) => call.capability === 'getTurnChanges');
  assert.equal(reads.length, 2, 'the refusal rereads the checkpoint');
  assert.ok(view.q('.turn-changes-line'), 'the error stays visible');
  await view.click(view.q('.turn-changes-line [aria-expanded]'));
  assert.match(view.q('.turn-changes-line-detail').textContent, /turn changes changed; refresh/);
  assert.equal(view.qa('.turn-changes-file')[1].dataset.reverted, 'true', 'the reread state is shown');
  await view.click(view.q('.turn-changes-action'));
  await settle();
  const reverts = view.calls.filter((call) => call.capability === 'revertTurnChanges');
  assert.deepEqual(
    reverts.map((call) => call.args),
    [
      ['cp', null, 7],
      ['cp', null, 9],
    ]
  );
  assert.equal(view.q('.turn-changes-line[role="alert"]'), null, 'the refusal is gone');
  assert.equal(view.q('.turn-changes-result .turn-changes-line-row > span').textContent, 'Changes undone');
  assert.equal(view.q('.turn-changes-action').textContent, 'Reapply');
});

test('Ctrl/Cmd+click opens a reverted rename at its old path and never a reverted added file', async (t) => {
  const view = await mountCard(t, {
    reply: () =>
      ready([
        file('src/new-name.ts', { status: 'R', oldPath: 'src/old-name.ts', state: 'reverted' }),
        file('src/added.ts', { status: 'A', state: 'reverted' }),
        file('src/renamed.ts', { status: 'R', oldPath: 'src/before.ts' }),
        file('src/created.ts', { status: 'A' }),
      ]),
    surface: { onOpenSessionDiff: undefined },
  });
  await view.click(view.q('.turn-changes-more'));
  const mains = view.qa('.turn-changes-file-main');
  for (const main of mains) await view.click(main, { ctrlKey: true });
  assert.deepEqual(view.opened, [
    [ROOT, 'src/old-name.ts'],
    [ROOT, 'src/renamed.ts'],
    [ROOT, 'src/created.ts'],
  ]);
  // Without a side dock a plain click opens the file, under the same rule.
  await view.click(mains[1]);
  assert.equal(view.opened.length, 3);
});

test('per-file revert confirms first; a reverted row is struck and offers reapply', async (t) => {
  const view = await mountCard(t, {
    reply: (request) => {
      if (request.capability === 'revertTurnChanges') {
        return ready(
          [
            file('a.ts'),
            file('src/b.ts', { state: 'reverted' }),
            file('c.ts', { revertable: false, reason: 'Edited after the turn' }),
          ],
          {
            revision: 8,
          }
        );
      }
      if (request.capability === 'reapplyTurnChanges') {
        return ready(
          [file('a.ts'), file('src/b.ts'), file('c.ts', { revertable: false, reason: 'Edited after the turn' })],
          {
            revision: 9,
          }
        );
      }
      return ready([
        file('a.ts'),
        file('src/b.ts'),
        file('c.ts', { revertable: false, reason: 'Edited after the turn' }),
      ]);
    },
  });
  const blocked = view.q('[aria-label="Revert c.ts"]');
  assert.equal(blocked.disabled, true);
  assert.equal(blocked.dataset.tooltip, 'Edited after the turn');
  await view.click(view.q('[aria-label="Revert src/b.ts"]'));
  assert.ok(view.q('.turn-review-confirm'));
  assert.equal(view.calls.filter((call) => call.capability === 'revertTurnChanges').length, 0);
  await view.click(view.q('[aria-label="Confirm revert of src/b.ts"]'));
  await settle();
  const revert = view.calls.find((call) => call.capability === 'revertTurnChanges');
  assert.deepEqual(revert.args, ['cp', 'src/b.ts', 7]);
  const row = view.qa('.turn-changes-file')[1];
  assert.equal(row.dataset.reverted, 'true');
  assert.equal(view.q('.turn-changes-result .turn-changes-line-row > span').textContent, 'Reverted src/b.ts');
  // Reapply confirms first too, and cancelling leaves the file reverted.
  await view.click(view.q('[aria-label="Reapply src/b.ts"]'));
  assert.ok(view.q('[aria-label="Confirm reapplying src/b.ts from this turn"]'));
  await view.click(view.q('[aria-label="Cancel reapply"]'));
  assert.equal(view.q('.turn-review-confirm'), null);
  assert.equal(view.calls.filter((call) => call.capability === 'reapplyTurnChanges').length, 0);
  await view.click(view.q('[aria-label="Reapply src/b.ts"]'));
  assert.equal(view.calls.filter((call) => call.capability === 'reapplyTurnChanges').length, 0);
  await view.click(view.q('[aria-label="Confirm reapply of src/b.ts"]'));
  await settle();
  const reapply = view.calls.find((call) => call.capability === 'reapplyTurnChanges');
  assert.deepEqual(reapply.args, ['cp', 'src/b.ts', 8]);
  assert.equal(view.qa('.turn-changes-file')[1].dataset.reverted, 'false');
});

test('a single reverted file is struck in its row and reapplied from the header as a whole turn', async (t) => {
  const view = await mountCard(t, {
    reply: (request) =>
      request.capability === 'reapplyTurnChanges'
        ? ready([file('a.ts')], { revision: 8 })
        : ready([file('a.ts', { state: 'reverted' })], { canUndo: false, canReapply: true }),
  });
  assert.equal(view.q('.turn-changes-file').dataset.reverted, 'true');
  assert.ok(view.q('[aria-label="Reapply a.ts"]'), 'the row keeps its faint per-file reapply');
  const action = view.q('.turn-changes-trail .turn-changes-action');
  assert.equal(action.textContent, 'Reapply');
  await view.click(action);
  await settle();
  assert.deepEqual(view.calls.find((call) => call.capability === 'reapplyTurnChanges').args, ['cp', null, 7]);
  assert.equal(view.q('.turn-changes-action').textContent, 'Undo');
});

test('a single-file card follows the whole-turn disabled and reason rules', async (t) => {
  await t.test('runtime reason', async (t) => {
    const blocked = await mountCard(t, {
      reply: () => ready([file('a.ts')], { canUndo: false, canReapply: false, reason: 'Files changed since' }),
    });
    assert.equal(blocked.q('.turn-changes-action').disabled, true);
    assert.equal(blocked.q('.turn-changes-action').dataset.tooltip, 'Files changed since');
  });
  await t.test('busy session', async (t) => {
    const busy = await mountCard(t, { reply: () => ready([file('a.ts')]), surface: { busy: true } });
    assert.equal(busy.q('.turn-changes-action').disabled, true);
    assert.equal(busy.q('.turn-changes-action').dataset.tooltip, 'Unavailable while the session is busy');
  });
});

test('hovering a row shows no diff popover and never fetches a patch', async (t) => {
  const view = await mountCard(t, { reply: () => ready([file('a.ts'), file('b.ts')]) });
  await act(async () => {
    view.q('.turn-changes-file-main').dispatchEvent(new view.dom.window.MouseEvent('mouseover', { bubbles: true }));
  });
  await settle(300);
  assert.equal(view.document.body.querySelector('[role="tooltip"]'), null);
  assert.equal(view.calls.filter((call) => call.args[0]?.patch).length, 0);
});
test('a newer turndone for the checkpoint refetches', async (t) => {
  let files = [file('a.ts'), file('b.ts')];
  const view = await mountCard(t, { reply: () => ready(files) });
  assert.equal(view.calls.length, 1);
  files = [file('a.ts'), file('b.ts'), file('c.ts')];
  await view.render(view.value, { ...view.ref, boundary: 'done-2' });
  await settle();
  assert.equal(view.calls.length, 2);
  assert.equal(view.q('.turn-changes-title strong').textContent, '3 files changed');
  // The same boundary answers from the cache.
  await view.render(view.value, { ...view.ref, boundary: 'done-2' });
  await settle();
  assert.equal(view.calls.length, 2);
});

test('per-file confirm moves focus in, and returns it to the row action or the header', async (t) => {
  const view = await mountCard(t, {
    reply: (request) =>
      request.capability === 'revertTurnChanges'
        ? ready([file('a.ts'), file('src/b.ts', { state: 'reverted' })], { revision: 8 })
        : ready([file('a.ts'), file('src/b.ts')]),
  });
  const active = () => view.document.activeElement;
  const trigger = () => view.q('[aria-label="Revert src/b.ts"]');
  trigger().focus();
  await view.click(trigger());
  assert.equal(active(), view.q('[aria-label="Cancel revert"]'), 'focus enters the confirm pair');
  // Cancel returns focus to the row's action.
  await view.click(view.q('[aria-label="Cancel revert"]'));
  assert.equal(active(), trigger());
  // Confirm: once the mutation settles, the row's action (now Reapply) has focus.
  await view.click(trigger());
  await view.click(view.q('[aria-label="Confirm revert of src/b.ts"]'));
  await settle();
  assert.equal(active(), view.q('[aria-label="Reapply src/b.ts"]'));
});

test('focus lands on the header button when the confirmed row disappears', async (t) => {
  const view = await mountCard(t, {
    reply: (request) =>
      request.capability === 'revertTurnChanges'
        ? ready([file('a.ts'), file('c.ts')], { revision: 8 })
        : ready([file('a.ts'), file('src/b.ts'), file('c.ts')]),
  });
  await view.click(view.q('[aria-label="Revert src/b.ts"]'));
  await view.click(view.q('[aria-label="Confirm revert of src/b.ts"]'));
  await settle();
  assert.equal(view.qa('.turn-changes-file').length, 2);
  assert.equal(view.document.activeElement, view.q('.turn-changes-summary'));
});

test('focus landing on a header scrolled out of view leaves the reader where they were', async (t) => {
  const view = await mountCard(t, {
    reply: (request) =>
      request.capability === 'revertTurnChanges'
        ? ready([file('a.ts'), file('c.ts')], { revision: 8 })
        : ready([file('a.ts'), file('src/b.ts'), file('c.ts')]),
  });
  // The card sits in a 400 px scroller read past its header, which is 300 px above the scroller's top.
  const scroller = view.q('#root');
  let top = 1000;
  Object.defineProperty(scroller, 'scrollTop', { configurable: true, get: () => top, set: (value) => (top = value) });
  const { HTMLElement } = view.dom.window;
  const rectOf = HTMLElement.prototype.getBoundingClientRect;
  const focus = HTMLElement.prototype.focus;
  t.after(() => {
    HTMLElement.prototype.getBoundingClientRect = rectOf;
    HTMLElement.prototype.focus = focus;
  });
  HTMLElement.prototype.getBoundingClientRect = function getBoundingClientRect() {
    if (this === scroller) return { top: 0, bottom: 400, height: 400, left: 0, right: 600, width: 600 };
    if (this.classList.contains('turn-changes-summary')) {
      const y = 700 - top;
      return { top: y, bottom: y + 30, height: 30, left: 0, right: 600, width: 600 };
    }
    return rectOf.call(this);
  };
  // As a browser does, a focus not told to stay put scrolls its element into view.
  HTMLElement.prototype.focus = function focusIntoView(options) {
    if (!options?.preventScroll && scroller.contains(this)) {
      const rect = this.getBoundingClientRect();
      if (rect.top < 0) scroller.scrollTop += rect.top;
      else if (rect.bottom > 400) scroller.scrollTop += rect.bottom - 400;
    }
    return focus.call(this, options);
  };
  await view.click(view.q('[aria-label="Revert src/b.ts"]'));
  await view.click(view.q('[aria-label="Confirm revert of src/b.ts"]'));
  await settle();
  assert.equal(view.document.activeElement, view.q('.turn-changes-summary'));
  assert.equal(scroller.scrollTop, 1000, 'the transcript keeps the reader where they were');
});

test('an unmeasured file takes the transcript edit counts, so the card agrees with the pane and island', async () => {
  const { withTranscriptCounts } = await import('./turn-changes-model.ts');
  const outside = 'C:/Users/me/Temp/outside/outside-note.txt';
  const files = [
    file(outside, { status: 'A', additions: 0, deletions: 0, unmeasured: true }),
    file('note.txt', { additions: 3 }),
  ];
  const items = [
    {
      id: 'w',
      kind: 'tool',
      name: 'write',
      args: { file_path: outside, content: 'Single line of text' },
      result: 'Created',
    },
  ];
  const filled = withTranscriptCounts(files, items, ROOT);
  assert.deepEqual(
    filled.map((entry) => [entry.additions, entry.deletions]),
    [
      [1, 0],
      [3, 1],
    ]
  );
  assert.equal(withTranscriptCounts(files, undefined, ROOT), files);
});

test('a tool round’s turn record is the one its card reads: the checkpoint and its end; a running turn has none', async () => {
  const { turnRecordOf } = await import('./turn-changes-model.ts');
  const items = [
    { kind: 'user', id: 'u1' },
    { kind: 'tool', id: 't1' },
    { kind: 'turndone', id: 'd1', checkpointId: 'cp-1' },
    { kind: 'user', id: 'u2', checkpointId: 'cp-2' },
    { kind: 'tool', id: 't2' },
    { kind: 'turndone', id: 'd2' },
    { kind: 'user', id: 'u3', checkpointId: 'cp-3' },
    { kind: 'tool', id: 't3' },
  ];
  const keys = ['a', 'a', 'a', 'b', 'b', 'b', 'c', 'c'];
  assert.deepEqual(turnRecordOf(items, keys, 'a'), { checkpointId: 'cp-1', boundary: 'd1' });
  assert.deepEqual(
    turnRecordOf(items, keys, 'b'),
    { checkpointId: 'cp-2', boundary: 'd2' },
    'its prompt’s, once the turn ended'
  );
  assert.deepEqual(
    turnRecordOf(items, keys, 'c'),
    { checkpointId: '', boundary: '' },
    'still running: no latest turn is inferred'
  );

  // Pre-steer and post-steer tool rounds share the turn's checkpoint and final boundary.
  const steeredItems = [
    { kind: 'user', id: 'u1', checkpointId: 'cp-steer' },
    { kind: 'tool', id: 't1' },
    { kind: 'user', id: 'u2', steered: true },
    { kind: 'tool', id: 't2' },
    { kind: 'turndone', id: 'd1', checkpointId: 'cp-steer' },
  ];
  const steeredKeys = ['turn:u1', 'turn:u1', 'attempt:1', 'attempt:1', 'attempt:1'];
  assert.deepEqual(turnRecordOf(steeredItems, steeredKeys, 'turn:u1'), {
    checkpointId: 'cp-steer',
    boundary: 'd1',
  });
  assert.deepEqual(turnRecordOf(steeredItems, steeredKeys, 'attempt:1'), {
    checkpointId: 'cp-steer',
    boundary: 'd1',
  });
});

/** A turn's rows as the transcript lists them: its prompt, the calls that wrote `paths`, and the reply its card stands on. */
const turnRows = (paths, checkpointId = 'cp') => [
  {
    _tag: 'UserMessage',
    key: 'u',
    turnKey: 't',
    item: { kind: 'user', id: checkpointId, text: 'do it' },
    attachedUser: false,
  },
  ...paths.map((path, at) => ({
    _tag: 'ToolActivity',
    key: `w${at}`,
    turnKey: 't',
    items: [
      {
        kind: 'tool',
        id: `w${at}`,
        name: 'write',
        args: { path, content: 'one\ntwo\nthree\n' },
        result: 'ok',
        count: 1,
        completedCount: 1,
      },
    ],
  })),
  {
    _tag: 'AssistantPart',
    key: 'r',
    turnKey: 't',
    item: { kind: 'assistant', id: 'r', text: 'done' },
    turnChanges: { checkpointId, boundary: 'done-1', trailing: false },
  },
];

test("a turn's own records name the files it changed: the write calls of its own turn, up to the row its card stands on", () => {
  const before = [
    {
      _tag: 'ToolActivity',
      key: 'old',
      turnKey: 't0',
      items: [{ kind: 'tool', id: 'old', name: 'write', args: { path: 'other.ts', content: 'x' }, result: 'ok' }],
    },
    {
      _tag: 'AssistantPart',
      key: 'r0',
      turnKey: 't0',
      item: { kind: 'assistant', id: 'r0', text: 'earlier' },
      turnChanges: { checkpointId: 'cp0', boundary: 'done-0', trailing: false },
    },
  ];
  const recorded = recordedTurnChanges([...before, ...turnRows([`${ROOT}/src/a.ts`, 'b.ts'])], 'cp', ROOT);
  // Listed in canonical core path order so frame 1 matches getTurnChanges without reordering.
  assert.deepEqual(
    recorded.files.map((entry) => [entry.path, entry.additions, entry.revertable]),
    [
      ['b.ts', 3, false],
      ['src/a.ts', 3, false],
    ]
  );
  assert.equal(recorded.canUndo, false, 'what can be undone is the core’s to say');
  // A turn whose end names a checkpoint of its own, after a turn that ended without a kept end row (no card row
  // between them): only its own turn's edits are its card's.
  const earlier = [
    {
      _tag: 'UserMessage',
      key: 'u0',
      turnKey: 't0',
      item: { kind: 'user', id: 'p0', text: 'before' },
      attachedUser: false,
    },
    {
      _tag: 'ToolActivity',
      key: 'w-old',
      turnKey: 't0',
      items: [{ kind: 'tool', id: 'w-old', name: 'write', args: { path: 'earlier.ts', content: 'x' }, result: 'ok' }],
    },
    { _tag: 'AssistantPart', key: 'r0', turnKey: 't0', item: { kind: 'assistant', id: 'r0', text: 'stopped' } },
  ];
  assert.deepEqual(
    recordedTurnChanges([...earlier, ...turnRows(['mine.ts'], 'end-checkpoint')], 'end-checkpoint', ROOT).files.map(
      (entry) => entry.path
    ),
    ['mine.ts']
  );
  // Consecutive write calls show as one card of several: each call in it is read.
  const several = turnRows([]);
  several.splice(1, 0, {
    _tag: 'ToolActivity',
    key: 'ws',
    turnKey: 't',
    items: [
      {
        kind: 'tool',
        id: 'agg',
        name: '__aggregate__',
        aggregate: true,
        count: 3,
        completedCount: 3,
        categories: { 'Write|Writing|Wrote|file|files': { count: 3 } },
        toolMembers: [
          { id: 'w1', name: 'write', args: { path: 'one.ts', content: 'a\nb\n' }, result: 'ok' },
          { id: 'w2', name: 'write', args: { path: 'two.ts', content: 'a\n' }, result: 'ok' },
          { id: 'w3', name: 'write', args: { path: 'bad.ts', content: 'a\n' }, result: 'denied', isError: true },
        ],
      },
    ],
  });
  assert.deepEqual(
    recordedTurnChanges(several, 'cp', ROOT).files.map((entry) => [entry.path, entry.additions]),
    [
      ['one.ts', 2],
      ['two.ts', 1],
    ],
    'the calls of a card of several, less the one that failed'
  );
  assert.equal(recordedTurnChanges(turnRows([]), 'cp', ROOT), null, 'a turn that wrote nothing has no card');
  assert.equal(recordedTurnChanges(turnRows(['a.ts']), 'another', ROOT), null);
});

test('a card is drawn from its turn’s records before the read answers, without blocking reveal, and the read fills that card', async (t) => {
  let answer;
  const view = await mountCard(t, {
    rows: turnRows(['a.ts', 'src/b.ts']),
    reply: () => new Promise((resolve) => (answer = resolve)),
  });
  const card = view.q('.turn-changes-card');
  assert.ok(card, 'in the commit that mounts its row, with the read still out');
  assert.equal(card.dataset.source, 'records');
  assert.equal(view.q('[data-transcript-pending]'), null, 'an unanswered read never blocks reveal');
  assert.equal(view.qa('.turn-changes-file').length, 2);
  assert.equal(view.q('.turn-changes-action').disabled, true, 'nothing is undone before the core has read the turn');
  // The read names the same files: the same card, with what only the core knows.
  await act(async () => answer(ready([file('a.ts'), file('src/b.ts')])));
  await settle();
  assert.equal(view.q('[data-transcript-pending]'), null);
  assert.equal(view.q('.turn-changes-card'), card, 'the card stays the element it was');
  assert.equal(card.dataset.source, undefined);
  assert.equal(view.qa('.turn-changes-file').length, 2);
  assert.equal(view.q('.turn-changes-action').disabled, false);
});

test('a held read in view shows a visible inline update control and lets the first press on Undo act', async (t) => {
  resetTurnChangesCache();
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
  const { dom, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent', 'MutationObserver'],
    rootId: 'root',
    globals: { IntersectionObserver: Intersecting, ResizeObserver: Resized },
  });
  // The card is as tall as what it draws: its header, its file rows and the toggle under them.
  const motion = installHeightMotion(dom.window, (element) => {
    if (element.classList.contains('transcript')) return 500;
    if (element.classList.contains('turn-changes-head')) return 44;
    if (element.classList.contains('turn-changes-file') || element.classList.contains('turn-changes-more-row')) {
      return 36;
    }
    return undefined;
  });
  t.after(() => motion.restore());
  let answerRead;
  const calls = [];
  dom.window.mixdogDesktop = {
    invokeCapability: async ({ capability, args }) => {
      calls.push({ capability, args });
      if (capability === 'getTurnChanges') {
        return new Promise((resolve) => {
          answerRead = (value) => resolve({ value });
        });
      }
      return {
        value: {
          ...ready([file('a.ts', { state: 'reverted' }), file('build/out.js', { state: 'reverted' })]),
          revision: 8,
          canUndo: false,
          canReapply: true,
        },
      };
    },
  };
  const surface = { sessionId: 's1', busy: false, turnRunning: false };
  const ref = { checkpointId: 'cp-held', boundary: 'done-1', trailing: false };
  await act(async () =>
    root.render(
      h(
        TurnRowsContext.Provider,
        { value: () => turnRows(['a.ts'], 'cp-held') },
        h(
          TurnChangesContext.Provider,
          { value: surface },
          h(
            'div',
            { className: 'transcript', 'data-following': 'true' },
            h('div', { className: 'transcript-virtual-row' }, h(TurnChangesCard, { turnChanges: ref }))
          )
        )
      )
    )
  );
  assert.equal(document.querySelectorAll('.turn-changes-file').length, 1);
  await act(async () =>
    answerRead({ ...ready([file('a.ts'), file('build/out.js')]), checkpointId: 'cp-held', revision: 7 })
  );
  await settle();
  // Height stays unchanged (1 file), inline update button is visible, whole-turn Undo is blocked while an unshown
  // revertable file exists so Undo NEVER acts on files the user cannot see, while per-file Undo on shown `a.ts` works.
  assert.equal(document.querySelectorAll('.turn-changes-file').length, 1, 'card height does not shift in view');
  const updateBtn = document.querySelector('.turn-changes-update');
  assert.ok(updateBtn, 'visible inline update control is shown');
  assert.equal(updateBtn.textContent, 'Show 1 more file');
  const undoBtn = document.querySelector('.turn-changes-action');
  assert.equal(undoBtn.disabled, true, 'whole-turn Undo is blocked until hidden revertable files are shown');
  const fileUndoBtn = document.querySelector('.turn-changes-file .turn-review-revert');
  assert.equal(fileUndoBtn.disabled, false, 'per-file Undo on the shown file is enabled');
  // Clicking whole-turn Undo while disabled must not revert hidden files.
  await act(async () => {
    undoBtn.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, cancelable: true }));
  });
  await settle();
  assert.equal(calls.filter((call) => call.capability === 'revertTurnChanges').length, 0, 'no undo on hidden files');
  // Revealing the hidden file via `Show 1 more file` expands the card and unlocks whole-turn Undo over all shown files.
  await act(async () => {
    updateBtn.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, cancelable: true }));
  });
  await settle();
  assert.equal(document.querySelectorAll('.turn-changes-file').length, 2, 'all changed files are now shown');
  const unlockedUndo = document.querySelector('.turn-changes-action');
  assert.equal(unlockedUndo.disabled, false, 'whole-turn Undo unlocks once every actionable file is visible');
  await act(async () => {
    unlockedUndo.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, cancelable: true }));
  });
  await settle();
  const reverts = calls.filter((call) => call.capability === 'revertTurnChanges');
  assert.equal(reverts.length, 1, 'whole-turn Undo acts once every file it covers is shown');
  assert.deepEqual(reverts[0].args, ['cp-held', null, 7], 'uses the live revision from the answered read');
});

test('a held read whose hidden extra file is view-only (shell-made, revertable: false) keeps whole-turn Undo enabled over the shown revertable file', async (t) => {
  resetTurnChangesCache();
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
  const { dom, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent', 'MutationObserver'],
    rootId: 'root',
    globals: { ResizeObserver: Resized, IntersectionObserver: Intersecting },
  });
  // The card is as tall as what it draws: its header, its file rows and the toggle under them.
  const motion = installHeightMotion(dom.window, (element) => {
    if (element.classList.contains('transcript')) return 500;
    if (element.classList.contains('turn-changes-head')) return 44;
    if (element.classList.contains('turn-changes-file') || element.classList.contains('turn-changes-more-row')) {
      return 36;
    }
    return undefined;
  });
  t.after(() => motion.restore());
  let answerRead;
  const calls = [];
  dom.window.mixdogDesktop = {
    invokeCapability: async ({ capability, args }) => {
      calls.push({ capability, args });
      if (capability === 'getTurnChanges') {
        return new Promise((resolve) => {
          answerRead = (value) => resolve({ value });
        });
      }
      return {
        value: {
          ...ready([
            file('a.ts', { state: 'reverted' }),
            file('build/out.js', { revertable: false, reason: 'changed outside file tools' }),
          ]),
          revision: 9,
          canUndo: false,
          canReapply: true,
        },
      };
    },
  };
  const surface = { sessionId: 's1', busy: false, turnRunning: false };
  const ref = { checkpointId: 'cp-shell', boundary: 'done-1', trailing: false };
  await act(async () =>
    root.render(
      h(
        TurnRowsContext.Provider,
        { value: () => turnRows(['a.ts'], 'cp-shell') },
        h(
          TurnChangesContext.Provider,
          { value: surface },
          h(
            'div',
            { className: 'transcript', 'data-following': 'true' },
            h('div', { className: 'transcript-virtual-row' }, h(TurnChangesCard, { turnChanges: ref }))
          )
        )
      )
    )
  );
  await act(async () =>
    answerRead({
      ...ready([
        file('a.ts'),
        file('build/out.js', { revertable: false, reason: 'changed outside file tools' }),
      ]),
      checkpointId: 'cp-shell',
      revision: 8,
    })
  );
  await settle();
  assert.equal(document.querySelectorAll('.turn-changes-file').length, 1);
  assert.equal(document.querySelector('.turn-changes-update')?.textContent, 'Show 1 more file');
  const undoBtn = document.querySelector('.turn-changes-action');
  assert.equal(undoBtn.disabled, false, 'view-only shell-made extra file does not block Undo of the shown file');
  await act(async () => {
    undoBtn.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, cancelable: true }));
  });
  await settle();
  assert.deepEqual(
    calls.filter((call) => call.capability === 'revertTurnChanges').map((call) => call.args),
    [['cp-shell', null, 8]]
  );
});

test('decodeTurnEndChanges preserves exact core file order including non-Git out-of-root entries sorted among inside files', async (t) => {
  resetTurnChangesCache();
  const { dom, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent'],
    rootId: 'root',
  });
  let answerRead;
  dom.window.mixdogDesktop = {
    invokeCapability: () =>
      new Promise((resolve) => {
        answerRead = (value) => resolve({ value });
      }),
  };
  const coreOrder = [
    { path: 'a.ts', status: 'M', additions: 1, deletions: 0, state: 'applied', revertable: true },
    { path: 'C:/other/b.ts', status: 'A', additions: 3, deletions: 0, outside: true, state: 'applied', revertable: false },
    { path: 'z.ts', status: 'M', additions: 2, deletions: 1, state: 'applied', revertable: true },
  ];
  const ref = {
    checkpointId: 'cp-nogit',
    boundary: 'done-1',
    trailing: false,
    changes: { root: ROOT, files: coreOrder },
  };
  await act(async () =>
    root.render(
      h(
        TurnChangesContext.Provider,
        { value: { sessionId: 's1', busy: false, turnRunning: false } },
        h(TurnChangesCard, { turnChanges: ref })
      )
    )
  );
  const paths = () => [...document.querySelectorAll('.turn-changes-file-main')].map((el) => el.title);
  assert.deepEqual(
    paths(),
    ['a.ts', 'C:/other/b.ts', 'z.ts'],
    'frame 1 keeps the core’s exact path order instead of pushing outside files to the end'
  );
  await act(async () => answerRead({ ...ready(coreOrder), checkpointId: 'cp-nogit', revision: 3 }));
  await settle();
  assert.deepEqual(
    paths(),
    ['a.ts', 'C:/other/b.ts', 'z.ts'],
    'rows do not reorder when getTurnChanges resolves'
  );
});

test('a read that lands while its pane is hidden is shown when the pane returns with its row out of view', async (t) => {
  resetTurnChangesCache();
  const resized = [];
  class Resized {
    constructor(callback) {
      this.callback = callback;
      resized.push(this);
    }
    observe() {}
    unobserve() {}
    disconnect() {
      this.callback = null;
    }
  }
  // Only a change of the row's intersection is told, and none happens here.
  class Intersecting {
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  const { dom, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent', 'MutationObserver'],
    rootId: 'root',
    globals: { ResizeObserver: Resized, IntersectionObserver: Intersecting },
  });
  let paneShown = true;
  const box = (top, height) => ({ top, bottom: top + height, height, left: 0, right: 400, width: 400, x: 0, y: top });
  // The view shows 0-500; the row stands below it. A hidden pane renders no box.
  dom.window.HTMLElement.prototype.getBoundingClientRect = function getBoundingClientRect() {
    if (!paneShown) return box(0, 0);
    if (this.classList.contains('transcript')) return box(0, 500);
    if (this.classList.contains('transcript-virtual-row')) return box(900, 200);
    if (this.classList.contains('turn-changes-card')) return box(900, 40 * Number(this.dataset.fileCount));
    return box(0, 0);
  };
  let answer;
  dom.window.mixdogDesktop = {
    invokeCapability: () => new Promise((resolve) => (answer = (value) => resolve({ value }))),
  };
  const surface = { sessionId: 's1', busy: false, turnRunning: false };
  const ref = { checkpointId: 'cp', boundary: 'done-1', trailing: false };
  await act(async () =>
    root.render(
      h(
        TurnRowsContext.Provider,
        { value: () => turnRows(['a.ts']) },
        h(
          TurnChangesContext.Provider,
          { value: surface },
          h(
            'div',
            { className: 'transcript', 'data-following': 'false' },
            h('div', { className: 'transcript-virtual-row' }, h(TurnChangesCard, { turnChanges: ref }))
          )
        )
      )
    )
  );
  const card = () => document.querySelector('.turn-changes-card');
  const files = () => document.querySelectorAll('.turn-changes-file').length;
  assert.equal(card()?.dataset.source, 'records');
  paneShown = false;
  await act(async () => answer(ready([file('a.ts'), file('b.ts')])));
  await settle();
  assert.equal(card().dataset.read, 'updating', 'a hidden row says nothing of where it is: the read is kept back');
  assert.equal(files(), 1);
  // The pane is shown again: its row takes its box, below the view.
  paneShown = true;
  await act(async () => {
    for (const observer of resized) observer.callback?.([], observer);
  });
  assert.equal(card().dataset.read, undefined);
  assert.equal(files(), 2, 'the read is shown');
});

test('the read names another set of files than the records did: the card changes then', async (t) => {
  await t.test('a file changed by other means joins the card', async (t) => {
    let answer;
    const view = await mountCard(t, {
      rows: turnRows(['a.ts']),
      reply: () => new Promise((resolve) => (answer = resolve)),
    });
    assert.equal(view.qa('.turn-changes-file').length, 1);
    await act(async () => answer(ready([file('a.ts'), file('build/out.js')])));
    await settle();
    assert.equal(view.qa('.turn-changes-file').length, 2);
  });
  await t.test('a turn whose record lists nothing loses its card', async (t) => {
    let answer;
    const view = await mountCard(t, {
      rows: turnRows(['a.ts']),
      reply: () => new Promise((resolve) => (answer = resolve)),
    });
    assert.ok(view.q('.turn-changes-card'));
    await act(async () => answer(ready([])));
    await settle();
    assert.equal(view.q('.turn-changes-card'), null);
  });
  await t.test('a read that fails leaves the card the records drew, saying so, and a click asks again', async (t) => {
    let fail = true;
    const view = await mountCard(t, {
      rows: turnRows(['a.ts']),
      reply: () => (fail ? new Error('offline') : ready([file('a.ts')])),
    });
    const card = view.q('.turn-changes-card');
    assert.equal(card?.dataset.source, 'records');
    assert.equal(card.dataset.read, 'failed');
    assert.match(card.title, /failed \(offline\)\. Click the card to read them again/);
    assert.match(view.q('.turn-changes-action').dataset.tooltip, /failed \(offline\)/);
    const asked = view.calls.length;
    fail = false;
    await view.click(view.q('.turn-changes-summary'));
    await settle();
    assert.equal(view.calls.length, asked + 1, 'the read is asked again');
    assert.equal(view.q('.turn-changes-card').dataset.source, undefined);
    assert.equal(view.q('.turn-changes-action').disabled, false);
  });
  await t.test('a turn the core still records after its last re-ask says so', async (t) => {
    // The whole backoff runs on the case's clock.
    t.mock.timers.enable({ apis: ['setTimeout'] });
    const view = await mountCard(t, {
      rows: turnRows(['a.ts']),
      reply: () => ({ ...ready([]), status: 'pending' }),
      settled: false,
    });
    const turn = () => act(async () => new Promise((resolve) => setImmediate(resolve)));
    await turn();
    assert.equal(view.calls.length, 1);
    assert.equal(view.q('.turn-changes-card').dataset.read, undefined, 'a re-ask is set: not stalled yet');
    for (const [delay, asked] of [400, 800, 1600, 3200, 6400, 12800].map((ms, n) => [ms, n + 2])) {
      await act(async () => t.mock.timers.tick(delay - 1));
      await turn();
      assert.equal(view.calls.length, asked - 1, `not asked before ${delay} ms`);
      await act(async () => t.mock.timers.tick(1));
      await turn();
      assert.equal(view.calls.length, asked);
    }
    await act(async () => t.mock.timers.tick(60_000));
    await turn();
    assert.equal(view.calls.length, 7, 'asked once and again six times, then no more');
    const card = view.q('.turn-changes-card');
    assert.equal(card?.dataset.read, 'stalled');
    assert.match(card.title, /still being recorded\. Click the card to read them again/);
  });
});

test('a reclosed trailing card stays held while running if its checkpoint never stood idle', async (t) => {
  const view = await mountCard(t, {
    reply: () => ready([file('a.ts')]),
    surface: { turnRunning: true, trailingCheckpointShown: false },
    turnChanges: { checkpointId: 'cp', boundary: 'd2', trailing: true, reclosed: true },
  });
  assert.equal(view.calls.length, 0, 'no read while continuous wake loop is still running');
  assert.equal(view.q('.turn-changes-card'), null, 'no mid-loop flash for an unshown reclosed checkpoint');

  // If the checkpoint had already stood while idle before a later wake, reclosed stays visible.
  await view.render({ ...view.value, turnRunning: true, trailingCheckpointShown: true });
  assert.equal(view.calls.length, 1);
  assert.ok(view.q('.turn-changes-card'), 'a checkpoint that already stood idle stays visible');
});

test('outside-root file click resolves its exact path and never joins onto the lead root', async (t) => {
  const worktreeFile = 'D:/worktrees/feat/src/app.ts';
  const outsideFile = file(worktreeFile, {
    outside: true,
    revertable: false,
    reason: 'file is outside the recorded root',
  });
  const legacyOutside = file('src/legacy.ts', {
    outside: true,
    revertable: false,
    reason: 'file is outside the recorded root',
  });

  await t.test('resolves absolute outside-root file via host path resolution, even without a lead root', async (t) => {
    for (const root of [ROOT, '']) {
      await t.test(root ? 'with lead root' : 'without lead root', async (t) => {
        const view = await mountCard(t, { reply: () => ready([outsideFile], { root }) });
        const resolvedCalls = [];
        view.dom.window.mixdogDesktop.resolveLocalPaths = async (paths, sessionId, options) => {
          resolvedCalls.push([paths, sessionId, options]);
          return [
            {
              absolutePath: worktreeFile,
              name: 'app.ts',
              dir: false,
              size: 12,
              projectPath: 'D:/worktrees/feat',
              relPath: 'src/app.ts',
              accessToken: 'tok-outside',
            },
          ];
        };
        await view.click(view.q('.turn-changes-file-main'), { ctrlKey: true });
        await settle();
        assert.deepEqual(resolvedCalls, [[[worktreeFile], 's1', { chatLink: true }]]);
        assert.deepEqual(view.opened, [['D:/worktrees/feat', 'src/app.ts', undefined, 'tok-outside']]);
      });
    }
  });

  await t.test('unresolved outside-root file opens nothing and reports an error toast', async (t) => {
    const view = await mountCard(t, { reply: () => ready([outsideFile]) });
    view.dom.window.mixdogDesktop.resolveLocalPaths = async () => [];
    await view.click(view.q('.turn-changes-file-main'), { ctrlKey: true });
    await settle();
    assert.deepEqual(view.opened, [], 'never falls back to opening under the lead root');
    assert.equal(view.toasts.length, 1);
  });

  await t.test('legacy relative outside-root record opens nothing', async (t) => {
    const view = await mountCard(t, { reply: () => ready([legacyOutside]) });
    let resolved = 0;
    view.dom.window.mixdogDesktop.resolveLocalPaths = async () => {
      resolved += 1;
      return [];
    };
    await view.click(view.q('.turn-changes-file-main'), { ctrlKey: true });
    await settle();
    assert.equal(resolved, 0);
    assert.deepEqual(view.opened, []);
  });
});

test('recordedTurnChanges resolves relative tool writes from another cwd as outside-root absolute paths', () => {
  const worktree = 'D:/worktrees/feat';
  const rows = [
    {
      _tag: 'UserMessage',
      key: 'u',
      turnKey: 't',
      item: { kind: 'user', id: 'cp', text: 'build preview' },
      attachedUser: false,
    },
    {
      _tag: 'ToolActivity',
      key: 'w0',
      turnKey: 't',
      items: [
        {
          kind: 'tool',
          id: 'w0',
          name: 'write',
          cwd: worktree,
          args: { file_path: 'docs/preview.html', content: '<h1>worktree</h1>\n' },
          result: 'Created docs/preview.html',
          count: 1,
          completedCount: 1,
        },
      ],
    },
    {
      _tag: 'AssistantPart',
      key: 'r',
      turnKey: 't',
      item: { kind: 'assistant', id: 'r', text: 'See [preview](docs/preview.html).' },
      turnChanges: { checkpointId: 'cp', boundary: 'done-1', trailing: false },
    },
  ];
  const recorded = recordedTurnChanges(rows, 'cp', ROOT);
  assert.deepEqual(
    recorded.files.map((entry) => [entry.path, entry.outside]),
    [['D:/worktrees/feat/docs/preview.html', true]],
    'never emits a lead-root relative path for a call made in another cwd'
  );
});

/** One card on a row in view, each `getTurnChanges` left for the case to answer. */
async function mountInView(t, ref) {
  resetTurnChangesCache();
  class Idle {
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  const { dom, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent', 'MutationObserver'],
    rootId: 'root',
    globals: { ResizeObserver: Idle, IntersectionObserver: Idle },
  });
  // The card is as tall as what it draws: its header, its file rows and the toggle under them.
  const motion = installHeightMotion(dom.window, (element) => {
    if (element.classList.contains('transcript')) return 500;
    if (element.classList.contains('turn-changes-head')) return 44;
    if (element.classList.contains('turn-changes-file') || element.classList.contains('turn-changes-more-row')) {
      return 36;
    }
    return undefined;
  });
  t.after(() => motion.restore());
  const reads = [];
  dom.window.mixdogDesktop = {
    invokeCapability: ({ capability }) =>
      new Promise((resolve) => {
        if (capability === 'getTurnChanges') reads.push((value) => resolve({ value }));
      }),
  };
  const render = (next) =>
    act(async () =>
      root.render(
        h(
          TurnChangesContext.Provider,
          { value: { sessionId: 's1', busy: false, turnRunning: false } },
          h(
            'div',
            { className: 'transcript' },
            h('div', { className: 'transcript-virtual-row' }, h(TurnChangesCard, { turnChanges: next }))
          )
        )
      )
    );
  await render(ref);
  await settle();
  return { document, reads, render };
}

test('a turn end that gains its changes after the row is shown does not put a card into the row in view', async (t) => {
  const ref = { checkpointId: 'cp-late', boundary: 'done-1', trailing: false };
  const view = await mountInView(t, ref);
  assert.equal(view.document.querySelectorAll('.turn-changes-card').length, 0);
  assert.equal(view.reads.length, 1);
  await view.render({ ...ref, changes: { root: ROOT, files: [file('a.ts')] } });
  await settle();
  assert.equal(view.document.querySelectorAll('.turn-changes-card').length, 0, 'the amended end redraws nothing');
  await act(async () => view.reads.at(-1)({ ...ready([file('a.ts')]), checkpointId: 'cp-late' }));
  await settle();
  assert.equal(view.document.querySelectorAll('.turn-changes-card').length, 0, 'the read is kept back from the row');
});

test('a turn whose record is gone keeps the card its turn end drew, with nothing to undo', async (t) => {
  const ref = {
    checkpointId: 'cp-gone',
    boundary: 'done-1',
    trailing: false,
    changes: { root: ROOT, files: [file('a.ts')] },
  };
  const view = await mountInView(t, ref);
  assert.equal(view.document.querySelectorAll('.turn-changes-file').length, 1);
  await act(async () => view.reads[0]({ ...ready([]), status: 'missing', checkpointId: 'cp-gone' }));
  await settle();
  assert.equal(view.document.querySelectorAll('.turn-changes-file').length, 1, 'the card stays');
  assert.equal(view.document.querySelector('.turn-changes-action')?.disabled, true);
});

test('a mounted card follows a turn end amended by an undo made elsewhere', async (t) => {
  const ref = {
    checkpointId: 'cp-far',
    boundary: 'done-1',
    trailing: false,
    changes: { root: ROOT, files: [file('a.ts')] },
  };
  const view = await mountInView(t, ref);
  await act(async () => view.reads[0]({ ...ready([file('a.ts')]), checkpointId: 'cp-far' }));
  await settle();
  assert.equal(view.document.querySelector('.turn-changes-action')?.textContent, 'Undo');
  await view.render({ ...ref, changes: { root: ROOT, files: [file('a.ts', { state: 'reverted' })] } });
  await settle();
  assert.equal(view.reads.length, 2, 'the amended end is read again');
  await act(async () =>
    view.reads[1]({
      ...ready([file('a.ts', { state: 'reverted' })], { revision: 8, canUndo: false, canReapply: true }),
      checkpointId: 'cp-far',
    })
  );
  await settle();
  assert.equal(view.document.querySelector('.turn-changes-action')?.textContent, 'Reapply');
});
