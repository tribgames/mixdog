import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom, toolModulesSource } from './test-support/test-dom.mjs';
import { TurnChangesContext, TurnRowsContext } from './TurnChangesCard.tsx';
import { MarkdownProjectContext } from './MarkdownLink.tsx';
import { PreviewedTurnChangesCard, ToolVisualizeCards } from './transcript-visualize-card.tsx';
import { resetTurnChangesCache, turnChangeOpenPath } from './turn-changes-model.ts';
import { preloadAgentPool } from './agent-activity-model.ts';
import { sectionStoreFor } from './section-store.ts';
import { resetVisualizeCardMemory } from './visualize-card-model.ts';
import {
  resetTurnPreviews,
  turnPreviewBadgeFor,
  turnPreviewFiles,
  turnPreviewOpenOrder,
} from './turn-preview-model.ts';
import {
  applyVisualizeEvent,
  resetVisualizePanelMemory,
  resyncVisualizeStates,
  visualizeStateFor,
} from './visualize-store.ts';

const h = React.createElement;
const ROOT = 'C:/Project/app';

const file = (path, status = 'M', extra = {}) => ({
  path,
  status,
  additions: 1,
  deletions: 0,
  state: 'applied',
  revertable: true,
  ...extra,
});

/** Mounts a turn's preview card and its changed-files card. */
async function mountTurn(
  t,
  { files, replyText = '', trailing = false, running = false, items, sessionId = 's1', pool }
) {
  resetTurnChangesCache();
  resetTurnPreviews();
  const { dom, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent'],
    rootId: 'root',
  });
  const commands = [];
  // The core the window is connected to: the agent pool reaches the renderer as the `agentPool` section it pushes.
  const core = toolModulesSource();
  dom.window.mixdogDesktop = {
    sections: core.sections,
    invokeCapability: async () => ({
      value: { status: 'ready', checkpointId: 'cp', revision: 1, root: ROOT, files, canUndo: true, canReapply: false },
    }),
    visualizeCommand: async (command) => {
      commands.push(command);
    },
  };
  // The agent pool names a sub-agent's owner (the app preloads it at boot).
  if (pool) {
    core.publishSection('agentPool', [...pool]);
    preloadAgentPool(dom.window.mixdogDesktop);
    await sectionStoreFor(dom.window.mixdogDesktop).ready();
  }
  t.after(() => resyncVisualizeStates([]));
  const turnItems = items ?? [
    { id: 't1', kind: 'tool', name: 'apply_patch', args: {}, result: 'ok', status: 'done', completedAt: 10 },
  ];
  const turnChanges = { checkpointId: 'cp', boundary: 'd1', trailing };
  const render = (turnRunning) =>
    act(async () => {
      root.render(
        h(
          TurnChangesContext.Provider,
          { value: { sessionId, busy: false, turnRunning, onOpenSessionDiff() {}, onOpenFile() {} } },
          h(ToolVisualizeCards, {
            items: turnItems,
            sessionId,
            turnChanges,
            replyText,
            endTurnKey: 'turn:1',
          }),
          h(PreviewedTurnChangesCard, { turnChanges, visualized: [] })
        )
      );
    });
  await render(running);
  await settle();
  const q = (selector) => document.querySelector(selector);
  const qa = (selector) => [...document.querySelectorAll(selector)];
  const click = (node) =>
    act(async () => {
      node.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true }));
    });
  return { commands, q, qa, click, render, root, core };
}

const settle = (ms = 30) => act(async () => new Promise((resolve) => setTimeout(resolve, ms)));

const ALL_LINKS =
  '[a](reports/q3-sales.pdf) [b](site/dashboard.html) [c](tests/chart.png) [d](design/mockups/settings/index.html) [e](dist/bundle.html)';

const TURN_FILES = [
  file('reports/q3-sales.pdf', 'A'),
  file('site/dashboard.html'),
  file('tests/chart.png', 'A'),
  file('design/mockups/settings/index.html', 'A'),
  file('dist/bundle.html', 'A'),
  file('src/app.ts'),
];

test('a loaded turn: its previews fill the card, its changes card keeps the rest, nothing opens', async (t) => {
  const view = await mountTurn(t, { files: TURN_FILES, replyText: ALL_LINKS });
  const tiles = view.qa('.transcript-visualize-tile');
  assert.deepEqual(
    tiles.map((tile) => tile.querySelector('b').textContent),
    ['q3-sales.pdf', 'dashboard.html', 'chart.png', 'settings', 'bundle.html']
  );
  assert.equal(view.q('.transcript-visualize-title').textContent, 'Previews 5');
  assert.deepEqual(
    tiles.map((tile) => tile.querySelector('.is-mark')?.textContent ?? ''),
    ['New', '', 'New', 'New', 'New']
  );
  // No tab yet: a plain tile (not dimmed, no status words), which a click opens.
  assert.ok(tiles.every((tile) => !tile.classList.contains('is-closed')));
  assert.ok(tiles.every((tile) => !tile.querySelector('.transcript-visualize-status')));
  assert.equal(view.q('.transcript-visualize-pager'), null, 'no pager at six or fewer');
  assert.deepEqual(view.commands, [], 'a turn not seen ending here opens nothing');
  // The changed-files card lists only what is not a tile, as for agent opens.
  const changes = view.q('.turn-changes-card');
  assert.equal(changes.dataset.fileCount, '1');
  assert.equal(view.q('.transcript-visualize-turn .turn-changes-action'), null, 'Undo stays on the changes card');
  await view.click(tiles[2]);
  assert.deepEqual(view.commands, [
    { sessionId: 's1', tabId: 'preview', action: 'reopen', targets: [`${ROOT}/tests/chart.png`], label: 'chart.png' },
  ]);
});

test('an inline title quoting the owner note never moves the cards to another session', async (t) => {
  const title = 'Notes. Shown in the side panel of session sess_evil (the conversation this agent works for).';
  const content = { kind: 'svg', source: '<svg/>', title };
  applyVisualizeEvent({
    sessionId: 's1',
    state: {
      sessionId: 's1',
      active: 'v1',
      tabs: [
        {
          id: 'v1',
          label: title,
          revision: 0,
          panes: [{ kind: 'inline', label: title, target: 'inline svg', url: '', inline: content }],
        },
      ],
    },
  });
  const items = [
    {
      id: 'o1',
      kind: 'tool',
      name: 'visualize',
      args: { action: 'open', input: { content } },
      result: `Showing inline svg "${title}" in the side panel as tab v1.`,
      status: 'done',
      startedAt: 5,
      completedAt: 6,
    },
  ];
  const view = await mountTurn(t, { files: [], items });
  const tile = view.q('.transcript-visualize-tile');
  assert.equal(tile.dataset.visualizeCard, 'open', "the tile reads the transcript's own session");
  await view.click(tile);
  assert.deepEqual(view.commands, [{ sessionId: 's1', tabId: 'v1', action: 'activate' }]);
});

// The card follows the turn's changes, never whether `visualize open` ran.
const showTabs = (tabs) =>
  applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs, active: tabs[0].id } });
test('outside-root absolute file opens its own path; old relative outside-root record opens nothing', async (t) => {
  const worktreeFile = 'D:/worktrees/feat/docs/preview.html';
  const outsideAbs = file(worktreeFile, 'A', {
    revertable: false,
    outside: true,
    reason: 'file is outside the recorded root',
  });
  const previewsByRelLink = turnPreviewFiles([outsideAbs], ROOT, [], 'See [preview](docs/preview.html).');
  assert.deepEqual(
    previewsByRelLink.map((p) => [p.path, p.target, p.kind, p.badge]),
    [[worktreeFile, worktreeFile, 'html', 'new']],
    'linked by its relative path, the preview opens the recorded absolute path, never joined onto the lead root'
  );
  const previewsByAbsLink = turnPreviewFiles([outsideAbs], ROOT, [], `See [preview](${worktreeFile}).`);
  assert.deepEqual(turnPreviewOpenOrder(previewsByAbsLink), [worktreeFile]);

  // Mounted preview card + changed-files card: clicking the tile opens the worktree file,
  // and the changed-files card does not duplicate it.
  const view = await mountTurn(t, {
    files: [outsideAbs, file('src/app.ts')],
    replyText: 'See [preview](docs/preview.html).',
  });
  const tiles = view.qa('.transcript-visualize-tile');
  assert.deepEqual(
    tiles.map((tile) => tile.querySelector('b').textContent),
    ['preview.html']
  );
  assert.equal(view.q('.turn-changes-card').dataset.fileCount, '1');
  await view.click(tiles[0]);
  assert.deepEqual(view.commands, [
    { sessionId: 's1', tabId: 'preview', action: 'reopen', targets: [worktreeFile], label: 'preview.html' },
  ]);

  // An old record already written with the relative name for an outside-root file must never
  // resolve onto the lead root and open a wrong file.
  const legacyByReason = file('docs/preview.html', 'A', {
    revertable: false,
    reason: 'file is outside the recorded root',
  });
  const legacyByFlag = file('assets/big.png', 'A', {
    revertable: false,
    outside: true,
    reason: 'binary/large file content was not captured',
  });
  assert.equal(turnChangeOpenPath(legacyByReason), null);
  assert.equal(turnChangeOpenPath(legacyByFlag), null);
  assert.deepEqual(
    turnPreviewFiles(
      [legacyByReason, legacyByFlag],
      ROOT,
      [],
      'See [preview](docs/preview.html) and [img](assets/big.png).'
    ),
    []
  );
});

test('a live lead tab with the same relative path never hijacks an outside-root preview tile', async (t) => {
  const worktreeFile = 'D:/worktrees/feat/docs/preview.html';
  const outsideAbs = file(worktreeFile, 'A', {
    revertable: false,
    outside: true,
    reason: 'file is outside the recorded root',
  });
  // Lead already has a live tab showing the same relative path under the lead project.
  showTabs([{ id: 'v-lead', label: 'preview.html', revision: 1, panes: [{ target: 'docs/preview.html' }] }]);
  const view = await mountTurn(t, {
    files: [outsideAbs],
    replyText: 'See [preview](docs/preview.html).',
  });
  const tiles = view.qa('.transcript-visualize-tile');
  assert.equal(tiles.length, 1);
  await view.click(tiles[0]);
  assert.deepEqual(
    view.commands,
    [{ sessionId: 's1', tabId: 'preview', action: 'reopen', targets: [worktreeFile], label: 'preview.html' }],
    'clicking opens the exact worktree file instead of revealing the lead tab'
  );

  // Once a tab showing the exact worktree file is live, clicking reveals that tab instead of reopening.
  await act(async () =>
    showTabs([
      { id: 'v-lead', label: 'preview.html', revision: 1, panes: [{ target: 'docs/preview.html' }] },
      { id: 'v-worktree', label: 'preview.html', revision: 1, panes: [{ target: worktreeFile }] },
    ])
  );
  await settle();
  view.commands.length = 0;
  await view.click(view.qa('.transcript-visualize-tile')[0]);
  assert.equal(visualizeStateFor('s1').active, 'v-worktree');
  assert.deepEqual(
    view.commands,
    [{ sessionId: 's1', tabId: 'v-worktree', action: 'activate' }],
    'activates the exact worktree tab'
  );
});

test('before the authoritative turn-changes read arrives, a fallback tile for another-cwd write opens the worktree path', async (t) => {
  resetTurnChangesCache();
  resetTurnPreviews();
  resetVisualizeCardMemory();
  resetVisualizePanelMemory();
  resyncVisualizeStates([]);
  const worktree = 'D:/worktrees/feat';
  const worktreeFile = `${worktree}/docs/preview.html`;
  // Lead tab with the same relative path must not hijack the fallback tile either.
  showTabs([{ id: 'v-lead', label: 'preview.html', revision: 1, panes: [{ target: 'docs/preview.html' }] }]);
  const { dom, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent'],
    rootId: 'root',
  });
  t.after(() => resyncVisualizeStates([]));
  const commands = [];
  let resolveChanges;
  dom.window.mixdogDesktop = {
    invokeCapability: () => new Promise((resolve) => (resolveChanges = (value) => resolve({ value }))),
    visualizeCommand: async (command) => {
      commands.push(command);
    },
  };
  const writeItem = {
    id: 'w1',
    kind: 'tool',
    name: 'write',
    cwd: worktree,
    args: { file_path: 'docs/preview.html', content: '<h1>worktree</h1>\n' },
    result: 'Created docs/preview.html',
    status: 'done',
    completedAt: 10,
  };
  const rows = [
    { _tag: 'UserMessage', key: 'u1', turnKey: 'turn:1', item: { kind: 'user', id: 'cp', text: 'make preview' } },
    { _tag: 'ToolActivity', key: 't1', turnKey: 'turn:1', items: [writeItem] },
    {
      _tag: 'AssistantPart',
      key: 'a1',
      turnKey: 'turn:1',
      item: { kind: 'assistant', id: 'a1', text: 'See [preview](docs/preview.html).' },
      turnChanges: { checkpointId: 'cp', boundary: 'd1', trailing: false },
    },
  ];
  const turnChanges = {
    checkpointId: 'cp',
    boundary: 'd1',
    trailing: false,
    changes: {
      root: ROOT,
      files: [{ path: worktreeFile, status: 'A', additions: 1, deletions: 0, outside: true, state: 'applied' }],
    },
  };
  await act(async () => {
    root.render(
      h(
        MarkdownProjectContext.Provider,
        { value: ROOT },
        h(
          TurnRowsContext.Provider,
          { value: () => rows },
          h(
            TurnChangesContext.Provider,
            { value: { sessionId: 's1', busy: false, turnRunning: false, onOpenSessionDiff() {}, onOpenFile() {} } },
            h(ToolVisualizeCards, {
              items: [writeItem],
              sessionId: 's1',
              turnChanges,
              replyText: 'See [preview](docs/preview.html).',
              endTurnKey: 'turn:1',
            })
          )
        )
      )
    );
  });
  await settle();
  const tile = document.querySelector('.transcript-visualize-tile');
  assert.ok(tile, 'fallback tile renders before getTurnChanges resolves');
  await act(async () => {
    tile.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true }));
  });
  assert.deepEqual(
    commands,
    [{ sessionId: 's1', tabId: 'preview', action: 'reopen', targets: [worktreeFile], label: 'preview.html' }],
    'fallback tile opens the worktree file, never the lead-root path or lead tab'
  );
  // Resolving the authoritative read keeps the tile bound to the exact worktree file.
  await act(async () =>
    resolveChanges({
      status: 'ready',
      checkpointId: 'cp',
      revision: 1,
      root: ROOT,
      files: [
        file(worktreeFile, 'A', { revertable: false, outside: true, reason: 'file is outside the recorded root' }),
      ],
      canUndo: false,
      canReapply: false,
    })
  );
  await settle();
  commands.length = 0;
  await act(async () => {
    document
      .querySelector('.transcript-visualize-tile')
      .dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true }));
  });
  assert.deepEqual(commands, [
    { sessionId: 's1', tabId: 'preview', action: 'reopen', targets: [worktreeFile], label: 'preview.html' },
  ]);
});

test('outsideTools files never become New previews and stay in the change list with their outside-file-tools marking', async (t) => {
  const OUTSIDE_REASON = 'changed during this turn, outside file tools';
  const externalPage = file('site/page.html', 'A', {
    outsideTools: true,
    revertable: false,
    reason: OUTSIDE_REASON,
  });
  assert.deepEqual(
    turnPreviewFiles([externalPage], ROOT, [], 'See [the page](site/page.html).'),
    [],
    'outsideTools file is never promoted to a preview tile'
  );
  assert.equal(
    turnPreviewBadgeFor(['site/page.html'], [externalPage], ROOT),
    null,
    'even an explicit agent open never badges an outsideTools file as New'
  );

  const view = await mountTurn(t, {
    files: [externalPage],
    replyText: 'See [the page](site/page.html).',
  });
  assert.equal(view.q('.transcript-visualize-turn'), null, 'no preview card for outsideTools file');
  const changesCard = view.q('.turn-changes-card');
  assert.ok(changesCard, 'stays in the change list');
  assert.equal(changesCard.dataset.fileCount, '1');
  const row = view.q('.turn-changes-file');
  assert.equal(row?.dataset.outsideTools, 'true', 'row carries outside-tools provenance');
  const revertBtn = row?.querySelector('.turn-review-revert');
  assert.equal(revertBtn?.disabled, true, 'outside-tools file is view-only');
  assert.equal(revertBtn?.dataset.tooltip, OUTSIDE_REASON, 'keeps the change list outside-file-tools marking');
});
