import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { installHeightMotion } from './test-support/height-motion.mjs';
import { TurnChangesCard, TurnChangesContext, TurnChangesUndo, TurnRowsContext } from './TurnChangesCard.tsx';
import { MessageUndoProvider } from './message-undo.tsx';
import { recordedTurnChanges, resetTurnChangesCache } from './turn-changes-model.ts';
import { useSessionDiffTurnTarget } from './session-diff-focus.ts';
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
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const view = await mountCard(t, {
    reply: (_request, calls) => (calls.length === 1 ? { ...ready([]), status: 'pending' } : ready([file('a.ts')])),
    settled: false,
  });
  const turn = () => act(async () => new Promise((resolve) => setImmediate(resolve)));
  await turn();
  assert.equal(view.q('.turn-changes-card'), null);
  assert.equal(view.calls.length, 1);
  await act(async () => t.mock.timers.tick(400));
  await turn();
  assert.equal(view.calls.length, 2);
  assert.ok(view.q('.turn-changes-card'));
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
    view
      .qa('.turn-changes-result-files li')
      .map((item) => [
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
  assert.equal(
    scope?.textContent,
    'Not covered by undo: ignored files, changes after the turn ended',
    'under the list'
  );
  assert.deepEqual(view.toasts, []);
  await view.click(view.q('.turn-changes-result .turn-changes-line-close'));
  assert.equal(view.q('.turn-changes-result'), null);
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

test('while a message undo runs the card says so and its actions wait', async (t) => {
  const view = await mountCard(t, {
    reply: () => ready([file('a.ts'), file('b.ts')]),
    pendingUndo: { opId: 'op-1', position: 'pos-1', mode: 'conversationAndFiles', phase: 'stopping' },
  });
  assert.equal(view.q('.turn-changes-line').textContent, 'Unavailable while undoing');
  assert.equal(view.q('.turn-changes-action').disabled, true);
  for (const button of view.qa('.turn-changes-file .turn-review-revert')) assert.equal(button.disabled, true);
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
      ...ready([file('a.ts'), file('build/out.js', { revertable: false, reason: 'changed outside file tools' })]),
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
