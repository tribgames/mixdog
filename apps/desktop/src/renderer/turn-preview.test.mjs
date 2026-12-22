import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom, toolModulesSource } from './test-support/test-dom.mjs';
import { TurnChangesContext, TurnRowsContext } from './TurnChangesCard.tsx';
import { MarkdownProjectContext } from './MarkdownLink.tsx';
import { PreviewedTurnChangesCard, ToolVisualizeCards } from './transcript-visualize-card.tsx';
import { resetTurnChangesCache, turnChangeOpenPath } from './turn-changes-model.ts';
import { versionProducedAt } from '../shared/visualize.ts';
import { linkedLocalPaths } from './markdown-plugins.ts';
import { preloadAgentPool } from './agent-activity-model.ts';
import { sectionStoreFor } from './section-store.ts';
import {
  noteVisualizeCards,
  resetVisualizeCardMemory,
  visualizeCardNewest,
  visualizeCardOwnVersion,
} from './visualize-card-model.ts';
import {
  claimTurnPreviewEnd,
  forgetTurnPreviewMarks,
  noteTurnPreviewTargets,
  noteTurnRunning,
  resetTurnPreviews,
  runningTurnKeyOf,
  takeTurnPreviewOpen,
  turnPreviewBadge,
  turnPreviewBadgeFor,
  turnPreviewFiles,
  turnPreviewOpenOrder,
  turnPreviewOpenPending,
  turnPreviewPage,
  turnPreviewTargets,
} from './turn-preview-model.ts';
import {
  applyVisualizeEvent,
  onVisualizeRevealRequested,
  openTurnPreviews,
  resetVisualizePanelMemory,
  resyncVisualizeStates,
  suppressVisualizeReveal,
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

const LINKS =
  'See [report](reports/q3-sales.pdf), `site/dashboard.html`, [deck](deck/review.pptx), [clip](media/clip.webm), ' +
  '[chart](tests/chart.png), [out](deliverables/out.html), [m](design/mockups/settings/index.html), ' +
  '[ding](sound/ding.mp3), [opened](site/opened.html), [ghost](gone.svg), [dist](dist/bundle.html).';

test('collection: linked panel kinds on disk, one per file, minus the agent opens', () => {
  const files = [
    file('reports/q3-sales.pdf', 'A'),
    file('site/dashboard.html'),
    file('tests/chart.png', 'A'),
    file('src/app.ts'),
    file('dist/bundle.html', 'A'),
    file('node_modules/pkg/readme.html'),
    // Git-ignored but in the record, so a file tool of the agent wrote it: an artifact once linked.
    // (A shell command's output never enters the record, so it has no entry at all.)
    file('deliverables/out.html', 'A', { ignored: true }),
    file('gone.svg', 'D'),
    file('undone.html', 'M', { state: 'reverted' }),
    file('C:/elsewhere/page.html'),
    file('deck/review.pptx', 'A'),
    file('media/clip.webm', 'A'),
    file('sound/ding.mp3', 'A'),
    file('design/mockups/settings/index.html', 'A'),
    file('site/opened.html'),
    file('src/renderer/desktop-pet.html'),
  ];
  const previews = turnPreviewFiles(files, ROOT, [`${ROOT}/site/opened.html`], LINKS);
  assert.deepEqual(
    previews.map((preview) => [preview.path, preview.kind, preview.badge]),
    [
      ['reports/q3-sales.pdf', 'pdf', 'new'],
      ['site/dashboard.html', 'html', null],
      ['tests/chart.png', 'image', 'new'],
      ['dist/bundle.html', 'html', 'new'],
      ['deliverables/out.html', 'html', 'new'],
      ['deck/review.pptx', 'document', 'new'],
      ['media/clip.webm', 'video', 'new'],
      ['sound/ding.mp3', 'audio', 'new'],
      ['design/mockups/settings/index.html', 'html', 'new'],
    ],
    'in the order the turn lists them; no folder is special; the unlinked ones are left to the diff card'
  );
  assert.equal(previews[0].target, `${ROOT}/reports/q3-sales.pdf`, 'opened by its path under the root');
  assert.equal(previews[0].created, true);
  // One tile per file, however its path is spelled; the root's separators normalized.
  const twice = turnPreviewFiles([file('a.svg'), file('./a.svg')], 'C:\\Project\\app', [], '[a](a.svg)');
  assert.deepEqual(
    twice.map((preview) => preview.target),
    ['C:/Project/app/a.svg']
  );
});

test('an edited previewable file nobody linked or opened gets no card; created+linked ones do', () => {
  const page = file('src/renderer/desktop-pet.html');
  assert.deepEqual(turnPreviewFiles([page], ROOT, [], 'Changed the title.'), []);
  assert.deepEqual(
    turnPreviewFiles([page], ROOT, [], 'Changed the title in desktop-pet.html.'),
    [],
    'a bare mention is no link'
  );
  assert.deepEqual(
    turnPreviewFiles([page], ROOT, [], 'Changed `src/renderer/desktop-pet.html`.').map((p) => p.path),
    ['src/renderer/desktop-pet.html']
  );
  for (const [path, reply] of [
    ['reports/a.pdf', '[a](reports/a.pdf)'],
    ['site/new.html', 'Done: `site/new.html`'],
    ['site/new2.html', 'Done: [x](./site/new2.html "t")'],
    ['site/abs.html', `[x](${ROOT}/site/abs.html)`],
  ]) {
    assert.deepEqual(
      turnPreviewFiles([file(path, 'A')], ROOT, [], reply).map((p) => p.path),
      [path],
      reply
    );
  }
  assert.deepEqual(
    turnPreviewFiles([file('site/x.html', 'A')], ROOT, [], '```\nsite/x.html\n```'),
    [],
    'fenced code is no link'
  );
});

test('preview classification uses only this turn’s own links and opens, never earlier loaded turns', () => {
  assert.deepEqual(turnPreviewFiles([file('reports/report.html')], ROOT, [], 'Fixed the header.'), []);
  assert.deepEqual(
    turnPreviewFiles([file('reports/report.html')], ROOT, [], 'Updated [the report](reports/report.html).').map(
      (p) => p.path
    ),
    ['reports/report.html'],
    'linked by this turn’s own reply'
  );
  assert.deepEqual(turnPreviewFiles([file('reports/other.html')], ROOT, [], 'See [r](reports/report.html).'), []);
});

test('linked paths: markdown links, inline code and prose paths, never fenced code or URLs', () => {
  const linked = linkedLocalPaths(
    '[a](reports/a.pdf) ![i](img/p.png) [w](https://x.dev/a.html) `site/b.html:12` see src/c.html and\n```\nd/e.html\n```'
  );
  assert.deepEqual(linked.sort(), ['img/p.png', 'reports/a.pdf', 'site/b.html', 'src/c.html']);
});
test('badges: New only for created files, none for modified ones, whatever the folder', () => {
  assert.equal(turnPreviewBadge(true), 'new');
  assert.equal(turnPreviewBadge(false), null);
  const files = [file('site/new.html', 'A'), file('site/old.html'), file('design/mockups/m/index.html')];
  assert.equal(turnPreviewBadgeFor(['site/new.html'], files, ROOT), 'new', 'an agent open of a created file');
  assert.equal(turnPreviewBadgeFor([`${ROOT}/site/old.html`], files, ROOT), null);
  assert.equal(turnPreviewBadgeFor(['design/mockups/m/index.html'], files, ROOT), null, 'no path-based mark');
  assert.equal(turnPreviewBadgeFor(['site/new.html', 'site/old.html'], files, ROOT), null, 'a split names no one file');
});

test('open order: every confident file, the first created one last (shown)', () => {
  const previews = turnPreviewFiles(
    [file('a.html'), file('b.pdf', 'A'), file('c.pdf', 'A'), file('d.png', 'A')],
    ROOT,
    [],
    '[a](a.html) [b](b.pdf) [c](c.pdf)'
  );
  assert.deepEqual(turnPreviewOpenOrder(previews), [`${ROOT}/a.html`, `${ROOT}/c.pdf`, `${ROOT}/b.pdf`]);
  assert.deepEqual(turnPreviewOpenOrder(turnPreviewFiles([file('d.png', 'A')], ROOT, [], '')), [], 'unlinked');
});

test('pagination: six per page, clamped', () => {
  const items = Array.from({ length: 8 }, (_, index) => index);
  assert.deepEqual(turnPreviewPage(items, 0), { items: [0, 1, 2, 3, 4, 5], page: 0, pages: 2 });
  assert.deepEqual(turnPreviewPage(items, 1), { items: [6, 7], page: 1, pages: 2 });
  assert.deepEqual(turnPreviewPage(items, 5), { items: [6, 7], page: 1, pages: 2 });
  assert.deepEqual(turnPreviewPage(items.slice(0, 6), 0).pages, 1);
  assert.deepEqual(turnPreviewPage([], 0), { items: [], page: 0, pages: 1 });
});

test('the live turn end is claimed once, only by the very turn seen running', () => {
  resetTurnPreviews();
  claimTurnPreviewEnd('s', 'turn:h', 'cp-history');
  assert.equal(turnPreviewOpenPending('s', 'cp-history'), false, 'a turn never seen running opens nothing');
  noteTurnRunning('s', 'turn:x');
  claimTurnPreviewEnd('s', 'turn:y', 'cp-y');
  assert.equal(turnPreviewOpenPending('s', 'cp-y'), false, "turn X's mark never opens checkpoint Y");
  claimTurnPreviewEnd('t', 'turn:x', 'cp-x');
  assert.equal(turnPreviewOpenPending('t', 'cp-x'), false, 'nor another session’s');
  claimTurnPreviewEnd('s', 'turn:x', 'cp-x');
  assert.equal(turnPreviewOpenPending('s', 'cp-x'), true);
  claimTurnPreviewEnd('s', 'turn:x', 'cp-x2');
  assert.equal(turnPreviewOpenPending('s', 'cp-x2'), false, 'one claim per seen run');
  assert.equal(takeTurnPreviewOpen('s', 'cp-x'), true);
  assert.equal(takeTurnPreviewOpen('s', 'cp-x'), false);
  // A reconnect or the transcript replaced drops the session's marks.
  noteTurnRunning('s', 'turn:z');
  forgetTurnPreviewMarks('s');
  claimTurnPreviewEnd('s', 'turn:z', 'cp-z');
  assert.equal(turnPreviewOpenPending('s', 'cp-z'), false);
});

test('the conversation marks its running turn and drops the marks on reconnect or leaving', async (t) => {
  resetTurnPreviews();
  const { root, dom } = installTestDom(t, { rootId: 'root' });
  const { useConversationLinkSurfaces } = await import('./use-conversation-link-surfaces.ts');
  function Probe({ running, turnKey, sessionId = 's' }) {
    useConversationLinkSurfaces(
      {},
      {
        turnChangesSessionId: sessionId,
        turnChangesBusy: running,
        turnChangesRunning: running,
        runningTurnKey: running ? turnKey : '',
      }
    );
    return null;
  }
  const show = (props) => act(async () => root.render(h(Probe, props)));
  await show({ running: true, turnKey: 'turn:x' });
  await show({ running: false });
  claimTurnPreviewEnd('s', 'turn:x', 'cp-x');
  assert.equal(takeTurnPreviewOpen('s', 'cp-x'), true, 'the turn seen running ends live');

  await show({ running: true, turnKey: 'turn:y' });
  await show({ running: false });
  await act(async () => dom.window.dispatchEvent(new dom.window.Event('mixdog:remote-reconnected')));
  claimTurnPreviewEnd('s', 'turn:y', 'cp-y');
  assert.equal(turnPreviewOpenPending('s', 'cp-y'), false, 'a reconnect onto the ended turn opens nothing');

  await show({ running: true, turnKey: 'turn:z' });
  await show({ running: false, sessionId: 'other' });
  claimTurnPreviewEnd('s', 'turn:z', 'cp-z');
  assert.equal(turnPreviewOpenPending('s', 'cp-z'), false, 'leaving the session drops its marks');
});

test("deleting a session discards its preview paths and pending opens but not another session's", async (t) => {
  const { root } = installTestDom(t, { rootId: 'root' });
  t.after(resetTurnPreviews);
  const { useSessionPaneSurfaces } = await import('./use-session-pane-surfaces.ts');
  let surfaces;
  function Probe() {
    surfaces = useSessionPaneSurfaces();
    return null;
  }
  await act(async () => root.render(h(Probe)));
  for (const id of ['gone', 'gone-other']) {
    noteTurnPreviewTargets(id, 'cp', [`${id}.pdf`]);
    noteTurnRunning(id, 'turn:x');
    claimTurnPreviewEnd(id, 'turn:x', 'cp');
  }
  await act(async () => surfaces.releaseDeletedSessionSurfaces('gone'));
  assert.deepEqual(turnPreviewTargets('gone', 'cp'), []);
  assert.equal(turnPreviewOpenPending('gone', 'cp'), false);
  assert.deepEqual(turnPreviewTargets('gone-other', 'cp'), ['gone-other.pdf']);
  assert.equal(turnPreviewOpenPending('gone-other', 'cp'), true);
});

test('turn previews open through main reopen; a panel the user closed is not revealed', async () => {
  resetVisualizePanelMemory();
  const sent = [];
  const reveals = [];
  const previous = globalThis.window;
  globalThis.window = {
    mixdogDesktop: {
      visualizeCommand: async (command) => {
        sent.push(command);
        // Main's open answers with its publish (an agent open's reveal).
        const tabs = sent.map((one, index) => ({
          id: `v${index + 1}`,
          label: 'x',
          revision: 0,
          panes: [{ target: one.targets[0] }],
        }));
        applyVisualizeEvent({
          sessionId: command.sessionId,
          state: { sessionId: command.sessionId, tabs, active: tabs.at(-1).id },
          reveal: true,
          tab: tabs.at(-1).id,
        });
      },
    },
  };
  const stop = onVisualizeRevealRequested((sessionId) => reveals.push(sessionId));
  try {
    suppressVisualizeReveal('closed');
    await openTurnPreviews('closed', ['C:/p/a.pdf']);
    assert.deepEqual(sent, [{ sessionId: 'closed', tabId: 'preview', action: 'reopen', targets: ['C:/p/a.pdf'] }]);
    assert.deepEqual(reveals, [], 'the closed panel stays closed');
    sent.length = 0;
    await openTurnPreviews('open', ['C:/p/b.html', 'C:/p/a.pdf']);
    assert.deepEqual(
      sent.map((command) => command.targets[0]),
      ['C:/p/b.html', 'C:/p/a.pdf']
    );
    assert.deepEqual(reveals, ['open', 'open'], 'the open policy brings the panel up, the last one shown');
  } finally {
    stop();
    globalThis.window = previous;
    resyncVisualizeStates([]);
    resetVisualizePanelMemory();
  }
});

test('a panel closed while turn previews are pending stays closed for every later reveal', async () => {
  resetVisualizePanelMemory();
  const sent = [];
  const reveals = [];
  const previous = globalThis.window;
  // `beforeReveal(n)` runs between the n-th request reaching main and its
  // reveal arriving here.
  let beforeReveal = () => {};
  globalThis.window = {
    mixdogDesktop: {
      visualizeCommand: async (command) => {
        sent.push(command);
        const tabs = sent
          .filter((one) => one.sessionId === command.sessionId)
          .map((one, index) => ({ id: `v${index + 1}`, label: 'x', revision: 0, panes: [{ target: one.targets[0] }] }));
        beforeReveal(tabs.length);
        applyVisualizeEvent({
          sessionId: command.sessionId,
          state: { sessionId: command.sessionId, tabs, active: tabs.at(-1).id },
          reveal: true,
          tab: tabs.at(-1).id,
        });
      },
    },
  };
  const stop = onVisualizeRevealRequested((sessionId) => reveals.push(sessionId));
  try {
    // Open at the start; the user closes the panel after the first reveal.
    beforeReveal = (n) => {
      if (n === 2) suppressVisualizeReveal('later');
    };
    await openTurnPreviews('later', ['C:/p/a.html', 'C:/p/b.pdf', 'C:/p/c.pdf']);
    assert.equal(sent.length, 3, 'every tab is still made');
    assert.deepEqual(reveals, ['later'], 'only the open before the close revealed the panel');
    assert.equal(visualizeStateFor('later').tabs.length, 3);

    // Closed after the request was sent, before its reveal arrived.
    sent.length = 0;
    reveals.length = 0;
    beforeReveal = () => suppressVisualizeReveal('racing');
    await openTurnPreviews('racing', ['C:/p/a.pdf']);
    assert.deepEqual(reveals, [], 'a close made before the reveal holds');
  } finally {
    stop();
    globalThis.window = previous;
    resyncVisualizeStates([]);
    resetVisualizePanelMemory();
  }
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

test('a preview keeps its picture once its tab is gone: after a restart nothing names that tab', async (t) => {
  const picture =
    'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==';
  const view = await mountTurn(t, {
    files: [file('site/kept.html')],
    replyText: '[a](site/kept.html)',
    sessionId: 'preview-kept',
  });
  const shown = () => view.q('.transcript-visualize-thumb img')?.getAttribute('src');
  const panel = (tabs) =>
    act(async () =>
      applyVisualizeEvent({
        sessionId: 'preview-kept',
        state: { sessionId: 'preview-kept', tabs, active: tabs[0]?.id ?? null },
      })
    );
  await panel([
    {
      id: 'v3',
      label: 'kept.html',
      revision: 0,
      panes: [{ kind: 'html', target: `${ROOT}/site/kept.html`, url: '' }],
      version: null,
      versions: [{ n: 1, at: 1 }],
      thumbnail: picture,
      thumbnailVersion: 1,
    },
  ]);
  assert.equal(shown(), picture);
  await panel([]);
  await settle();
  assert.equal(shown(), picture);
});

test('every changed file a tile: no changes card, Undo on the preview card', async (t) => {
  const view = await mountTurn(t, {
    files: [file('reports/a.pdf', 'A'), file('site/b.html')],
    replyText: '[a](reports/a.pdf) [b](site/b.html)',
  });
  assert.equal(view.q('.turn-changes-card'), null);
  assert.ok(view.q('.transcript-visualize-turn .turn-changes-action'), 'the turn’s Undo sits on the preview card');
});

test('a live turn end opens its confident previews once, the first created shown last', async (t) => {
  const view = await mountTurn(t, {
    files: TURN_FILES,
    replyText: '[m](design/mockups/settings/index.html) [p](reports/q3-sales.pdf)',
    trailing: true,
    running: true,
  });
  assert.equal(view.q('.transcript-visualize-turn'), null, 'nothing appears while the turn runs');
  assert.equal(view.q('.turn-changes-card'), null);
  noteTurnRunning('s1', 'turn:other');
  await view.render(false);
  await settle();
  assert.deepEqual(view.commands, [], 'another turn’s running mark opens nothing here');
  await act(async () => view.root.render(null));
  await view.render(true);
  noteTurnRunning('s1', 'turn:1');
  await view.render(false);
  await settle();
  assert.deepEqual(
    view.commands.map((command) => command.targets[0]),
    [`${ROOT}/design/mockups/settings/index.html`, `${ROOT}/reports/q3-sales.pdf`],
    'files the reply did not link are not tiles, so not opened'
  );
  await view.render(false);
  await settle();
  assert.equal(view.commands.length, 2, 'a re-render opens nothing again');
  await act(async () => view.root.render(null));
  await view.render(false);
  await settle();
  assert.equal(view.commands.length, 2, 'nor does a remount');
});

test('a live turn end opens its previews once the host shows that turn, also while the next turn is held', async (t) => {
  // The turn's last tool round ran at 10 (mountTurn); the host holds its work since 5.
  const held = (heldSince) =>
    applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs: [], active: null }, held: true, heldSince });
  held(5);
  const view = await mountTurn(t, {
    files: TURN_FILES,
    replyText: '[p](reports/q3-sales.pdf)',
    trailing: true,
    running: true,
  });
  noteTurnRunning('s1', 'turn:1');
  await view.render(false);
  await settle();
  assert.ok(view.q('.transcript-visualize-turn'), 'its card is drawn at its end');
  assert.deepEqual(view.commands, [], 'the host has not applied this turn’s end yet');
  // The end is applied while the next turn already runs: the hold moves on to that turn's start.
  await act(async () => held(500));
  await settle();
  assert.deepEqual(
    view.commands.map((command) => command.targets[0]),
    [`${ROOT}/reports/q3-sales.pdf`],
    'its previews open now, not at the next turn’s end'
  );
  await act(async () => applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs: [], active: null } }));
  await settle();
  assert.equal(view.commands.length, 1, 'the next turn’s end opens nothing again');
});

test("a sub-agent's preview-only turn opens its previews in the conversation it works for", async (t) => {
  const pool = [{ sessionId: 'sub-1', parentSessionId: 'lead', ownerSessionId: 'lead', tag: 'worker' }];
  const view = await mountTurn(t, {
    files: TURN_FILES,
    replyText: '[p](reports/q3-sales.pdf)',
    trailing: true,
    running: true,
    sessionId: 'sub-1',
    pool,
  });
  noteTurnRunning('sub-1', 'turn:1');
  await view.render(false);
  await settle();
  assert.deepEqual(
    view.commands.map((command) => [command.sessionId, command.action, command.targets[0]]),
    [['lead', 'reopen', `${ROOT}/reports/q3-sales.pdf`]],
    'opened in the owner panel, never under the unlisted sub-agent'
  );
  // Its tile finds the tab the open made there.
  await act(async () =>
    applyVisualizeEvent({
      sessionId: 'lead',
      state: {
        sessionId: 'lead',
        active: 'v1',
        tabs: [
          {
            id: 'v1',
            label: 'q3-sales.pdf',
            revision: 0,
            panes: [{ kind: 'pdf', label: 'q3-sales.pdf', target: `${ROOT}/reports/q3-sales.pdf`, url: '' }],
          },
        ],
      },
    })
  );
  view.commands.length = 0;
  await view.click(view.q('.transcript-visualize-tile'));
  assert.deepEqual(view.commands, [{ sessionId: 'lead', tabId: 'v1', action: 'activate' }]);
});

test("a finished sub-agent's card keeps the owner the host stamped once its pool row is gone", async (t) => {
  resetVisualizeCardMemory();
  const pool = [{ sessionId: 'sub-1', parentSessionId: 'lead', ownerSessionId: 'lead', tag: 'worker' }];
  const target = 'site/a.html';
  applyVisualizeEvent({
    sessionId: 'lead',
    state: {
      sessionId: 'lead',
      active: 'v1',
      tabs: [{ id: 'v1', label: 'a.html', revision: 0, panes: [{ kind: 'html', label: 'a.html', target, url: '' }] }],
    },
  });
  const items = [
    {
      id: 'o1',
      kind: 'tool',
      name: 'visualize',
      args: { action: 'open', input: { targets: [target] } },
      result: `Showing ${target} (html) in the side panel as tab v1.`,
      // What the runtime restores from the stored result (visualize-bridge/tool-meta.mjs).
      toolMeta: { code: 'visualize_owner', missing: [], ownerSessionId: 'lead' },
      status: 'done',
      startedAt: 5,
      completedAt: 6,
    },
  ];
  const view = await mountTurn(t, { files: [], items, sessionId: 'sub-1', pool });
  assert.equal(view.q('.transcript-visualize-tile').dataset.visualizeCard, 'open');
  // The sub-agent finished: the core pushes the pool without its row.
  await act(async () => view.core.publishSection('agentPool', []));
  await settle();
  const tile = view.q('.transcript-visualize-tile');
  assert.equal(tile.dataset.visualizeCard, 'open', 'still the tab in the owner panel, not closed');
  await view.click(tile);
  assert.deepEqual(view.commands, [{ sessionId: 'lead', tabId: 'v1', action: 'activate' }]);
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

test('a turn with recorded changes but no tool rounds still gets its previews, in both modes', async (t) => {
  for (const agentMode of [false, true]) {
    await t.test(agentMode ? 'agent mode' : 'coding mode', async (t) => {
      resetTurnChangesCache();
      resetTurnPreviews();
      const { dom, document, root } = installTestDom(t, {
        expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent'],
        rootId: 'root',
      });
      const commands = [];
      dom.window.mixdogDesktop = {
        invokeCapability: async () => ({
          value: {
            status: 'ready',
            checkpointId: 'cp',
            revision: 1,
            root: ROOT,
            files: [file('reports/a.pdf', 'A'), file('src/x.ts')],
            canUndo: true,
            canReapply: false,
          },
        }),
        visualizeCommand: async (command) => {
          commands.push(command);
        },
      };
      t.after(() => resyncVisualizeStates([]));
      const { useConversationRowRenderer } = await import('./use-conversation-row-renderer.ts');
      const rows = [
        { _tag: 'UserMessage', key: 'u1', turnKey: 'turn:u1', item: { kind: 'user', id: 'u1', text: 'go', at: 1 } },
        {
          _tag: 'AssistantPart',
          key: 'a1',
          turnKey: 'turn:u1',
          item: { kind: 'assistant', id: 'a1', text: 'Wrote [it](reports/a.pdf).', at: 2 },
          turnChanges: { checkpointId: 'cp', boundary: 'd1', trailing: true },
        },
      ];
      function Rows() {
        const { renderTranscriptRow } = useConversationRowRenderer({
          snapshot: { sessionId: 's1' },
          disclosureScope: 's1',
          readOnly: false,
          transitioning: false,
          renderAssistantRow: () => 'assistant',
          onOpenSettings() {},
          settledItems: [],
          settledTurnKeys: [],
          optimisticActivityStartedAt: 0,
          submit: async () => true,
          questionCard: null,
          agentMode,
        });
        return h(
          TurnChangesContext.Provider,
          { value: { sessionId: 's1', busy: false, turnRunning: false, onOpenSessionDiff() {}, onOpenFile() {} } },
          rows.map((row, index) => h('div', { key: row.key }, renderTranscriptRow(row, index, rows)))
        );
      }
      noteTurnRunning('s1', 'turn:u1');
      await act(async () => root.render(h(Rows)));
      await settle();
      const tiles = [...document.querySelectorAll('.transcript-visualize-tile')];
      assert.deepEqual(
        tiles.map((tile) => tile.querySelector('b').textContent),
        ['a.pdf']
      );
      assert.equal(document.querySelector('.transcript-visualize-turn').classList.contains('is-compact'), agentMode);
      const changesCard = document.querySelector('.turn-changes-card');
      if (agentMode) assert.equal(changesCard, null, 'a bot chat shows no changed-files card');
      else assert.equal(changesCard.dataset.fileCount, '1', 'the rest stays a diff');
      assert.deepEqual(
        commands.map((command) => command.targets[0]),
        [`${ROOT}/reports/a.pdf`],
        'its live end is claimed and opens its confident preview'
      );
    });
  }
});

test('a turn keeps one running key across its re-key to the checkpoint', () => {
  const items = [
    { kind: 'user', id: 'u1' },
    { kind: 'assistant', id: 'a1' },
    { kind: 'turndone', id: 'd1' },
  ];
  assert.equal(
    runningTurnKeyOf(items, ['checkpoint:cp', 'checkpoint:cp', 'checkpoint:cp'], 'checkpoint:cp'),
    'turn:u1'
  );
  assert.equal(runningTurnKeyOf(items, ['turn:u1', 'turn:u1', 'turn:u1'], 'turn:u1'), 'turn:u1');
  assert.equal(runningTurnKeyOf([], [], 'checkpoint:cp'), 'checkpoint:cp', 'an unknown turn keeps its key');
});

test('a live turn end claims its running mark although the turn re-keys to its checkpoint', async (t) => {
  resetTurnChangesCache();
  resetTurnPreviews();
  const { dom, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent'],
    rootId: 'root',
  });
  const commands = [];
  dom.window.mixdogDesktop = {
    invokeCapability: async () => ({
      value: {
        status: 'ready',
        checkpointId: 'cp',
        revision: 1,
        root: ROOT,
        files: [
          file('design/mockups/home.html', 'A'),
          file('design/mockups/settings.html', 'A'),
          file('notes-new.md', 'A'),
        ],
        canUndo: true,
        canReapply: false,
      },
    }),
    visualizeCommand: async (command) => {
      commands.push(command);
    },
  };
  t.after(() => resyncVisualizeStates([]));
  const { useConversationRowRenderer } = await import('./use-conversation-row-renderer.ts');
  const { useConversationLinkSurfaces } = await import('./use-conversation-link-surfaces.ts');
  const { transcriptTurnKeys } = await import('./renderer-logic.mjs');
  const user = { kind: 'user', id: 'u1', text: 'make mockups', at: 1 };
  const reply = {
    kind: 'assistant',
    id: 'a1',
    text: 'Created design/mockups/home.html and design/mockups/settings.html.',
    at: 2,
  };
  const turndone = { kind: 'turndone', id: 'd1', status: 'done', checkpointId: 'cp', at: 3 };
  function Conversation({ ended }) {
    const settledItems = ended ? [user, reply, turndone] : [user];
    const settledTurnKeys = transcriptTurnKeys(settledItems);
    const links = useConversationLinkSurfaces(
      {},
      {
        turnChangesSessionId: 's1',
        turnChangesBusy: !ended,
        turnChangesRunning: !ended,
        runningTurnKey: ended ? '' : settledTurnKeys.at(-1),
      }
    );
    const { renderTranscriptRow } = useConversationRowRenderer({
      snapshot: { sessionId: 's1' },
      disclosureScope: 's1',
      readOnly: false,
      transitioning: false,
      renderAssistantRow: () => 'assistant',
      onOpenSettings() {},
      settledItems,
      settledTurnKeys,
      optimisticActivityStartedAt: 0,
      submit: async () => true,
      questionCard: null,
      agentMode: false,
    });
    const rows = [
      { _tag: 'UserMessage', key: 'u1', turnKey: settledTurnKeys[0], item: user },
      ...(ended
        ? [
            {
              _tag: 'AssistantPart',
              key: 'a1',
              turnKey: settledTurnKeys[1],
              item: reply,
              turnChanges: { checkpointId: 'cp', boundary: 'd1', trailing: true },
            },
          ]
        : []),
    ];
    return h(
      TurnChangesContext.Provider,
      { value: links.turnChangesSurface },
      rows.map((row, index) => h('div', { key: row.key }, renderTranscriptRow(row, index, rows)))
    );
  }
  await act(async () => root.render(h(Conversation, { ended: false })));
  await settle();
  assert.equal(transcriptTurnKeys([user])[0], 'turn:u1');
  assert.equal(transcriptTurnKeys([user, reply, turndone])[1], 'checkpoint:cp', 'the turn re-keys at its end');
  assert.deepEqual(commands, [], 'nothing opens while the turn runs');
  await act(async () => root.render(h(Conversation, { ended: true })));
  await settle();
  assert.deepEqual(
    [...document.querySelectorAll('.transcript-visualize-tile b')].map((tile) => tile.textContent),
    ['home.html', 'settings.html'],
    'the markdown file is no panel kind, so it gets no tile'
  );
  assert.deepEqual(
    commands.map((command) => command.targets[0]),
    [`${ROOT}/design/mockups/settings.html`, `${ROOT}/design/mockups/home.html`],
    'both mockups open, the first created shown last'
  );
});

// The card follows the turn's changes, never whether `visualize open` ran.
const showTabs = (tabs) =>
  applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs, active: tabs[0].id } });
const mockupTab = (id, name, versions) => ({
  id,
  label: name,
  revision: 0,
  panes: [{ target: `${ROOT}/design/mockups/${name}` }],
  ...(versions ? { versions: Array.from({ length: versions }, (_, index) => ({ n: index + 1, at: index })) } : {}),
});
const tilesOf = (view) =>
  view.qa('.transcript-visualize-tile').map((tile) => [tile.querySelector('b').textContent, tile.dataset.version]);

test('a turn that links a Git-ignored artifact it modified gets its card and matches its live tab', async (t) => {
  showTabs([mockupTab('v1', 'a.html', 2)]);
  const view = await mountTurn(t, {
    files: [file('design/mockups/a.html', 'M', { ignored: true })],
    replyText: 'Updated [a.html](design/mockups/a.html).',
  });
  assert.deepEqual(tilesOf(view), [['a.html', '2']]);
  assert.equal(view.q('.transcript-visualize-tile').dataset.visualizeTab, 'v1');
  assert.equal(view.q('.transcript-visualize-turn').dataset.visualizeCount, '1');
});

test('a changed file shown beside another in one tab takes that tab: its title and picture, never a blank tile', async (t) => {
  showTabs([
    {
      id: 'v6',
      label: 'Mockups',
      revision: 0,
      panes: [{ target: `${ROOT}/design/mockups/a.html` }, { target: `${ROOT}/design/mockups/b.html` }],
    },
  ]);
  const view = await mountTurn(t, {
    files: [file('design/mockups/b.html', 'M', { ignored: true })],
    replyText: 'Updated [b.html](design/mockups/b.html).',
  });
  assert.deepEqual(tilesOf(view), [['Mockups', undefined]]);
  assert.equal(view.q('.transcript-visualize-tile').dataset.visualizeTab, 'v6');
  assert.ok(!view.q('.transcript-visualize-tile').classList.contains('is-closed'));
});

test('a turn that opened one artifact and linked another it changed has one card with both', async (t) => {
  showTabs([mockupTab('v1', 'a.html', 2), mockupTab('v2', 'b.html')]);
  const open = {
    id: 'open-b',
    kind: 'tool',
    name: 'visualize',
    args: { action: 'open', input: { targets: [`${ROOT}/design/mockups/b.html`] } },
    result: 'Showing b.html (html) in the side panel as tab v2.',
    status: 'done',
    startedAt: 5,
    completedAt: 6,
  };
  const view = await mountTurn(t, {
    items: [open],
    replyText: 'Also updated [a.html](design/mockups/a.html).',
    files: [
      file('design/mockups/a.html', 'M', { ignored: true }),
      file('design/mockups/b.html', 'A', { ignored: true }),
    ],
  });
  assert.equal(view.qa('.transcript-visualize-turn').length, 1);
  assert.deepEqual(
    tilesOf(view)
      .map(([name]) => name)
      .sort(),
    ['a.html', 'b.html']
  );
});

test('later visualize panel opens never reclassify an earlier turn’s changes card into a preview', async (t) => {
  const view = await mountTurn(t, {
    files: [file('design/mockups/a.html', 'M')],
    replyText: 'Updated the markup.',
  });
  assert.equal(view.q('.transcript-visualize-turn'), null, 'not surfaced in turn 1: no preview');
  assert.equal(view.q('.turn-changes-card')?.dataset.fileCount, '1', 'turn 1 shows a changes card');

  // A later turn opens design/mockups/a.html in the live panel: turn 1 must NEVER reclassify.
  await act(async () => showTabs([mockupTab('v1', 'a.html', 1)]));
  assert.equal(view.q('.transcript-visualize-turn'), null, 'turn 1 stays without previews after later panel open');
  assert.equal(view.q('.turn-changes-card')?.dataset.fileCount, '1', 'turn 1 keeps its changes card');
});

test('closing a live panel tab never reclassifies a turn’s preview back into a changes card', async (t) => {
  showTabs([mockupTab('v1', 'a.html', 1)]);
  const view = await mountTurn(t, {
    files: [file('design/mockups/a.html', 'M')],
    replyText: 'Updated [a.html](design/mockups/a.html).',
  });
  assert.deepEqual(tilesOf(view), [['a.html', '1']]);
  assert.equal(view.q('.turn-changes-card'), null);

  await act(async () => applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs: [], active: null } }));
  assert.equal(view.qa('.transcript-visualize-tile').length, 1, 'preview tile stays classified as a preview');
  assert.equal(view.q('.turn-changes-card'), null, 'never falls back into a changes card');
});

test('a turn that changed no visualize artifact gets no card', async (t) => {
  showTabs([mockupTab('v1', 'a.html', 2)]);
  // A shell command's ignored output is not in the turn's record: no entry, no card.
  const view = await mountTurn(t, { files: [file('src/app.ts'), file('dist/out.html', 'A', { ignored: true })] });
  assert.equal(view.q('.transcript-visualize-turn'), null);
});

test('an agent-written Git-ignored deliverable gets a card even with no open tab', async (t) => {
  const view = await mountTurn(t, {
    files: [file('deliverables/report.pdf', 'A', { ignored: true })],
    replyText: '[r](deliverables/report.pdf)',
  });
  assert.deepEqual(
    tilesOf(view).map(([name]) => name),
    ['report.pdf']
  );
});

test('turn 1 creates and links report.html → card; the source page stays in the diff only', async (t) => {
  const view = await mountTurn(t, {
    files: [file('reports/report.html', 'A'), file('src/renderer/desktop-pet.html')],
    replyText: 'Made [the report](reports/report.html).',
  });
  assert.deepEqual(
    tilesOf(view).map(([name]) => name),
    ['report.html']
  );
  assert.equal(view.q('.turn-changes-card').dataset.fileCount, '1');
});

test('turn 2 editing report.html without linking it stays a changes card regardless of loaded earlier turns', async (t) => {
  const view = await mountTurn(t, {
    files: [file('reports/report.html'), file('src/renderer/desktop-pet.html')],
    replyText: 'Fixed the header.',
  });
  assert.equal(view.q('.transcript-visualize-turn'), null, 'not linked in turn 2: stays a changes card');
  assert.equal(view.q('.turn-changes-card')?.dataset.fileCount, '2', 'both files stay in turn 2’s changes card');
});

test('an HTML page never linked or opened never gets a card', async (t) => {
  const view = await mountTurn(t, { files: [file('src/renderer/desktop-pet.html')], replyText: 'Fixed the title.' });
  assert.equal(view.q('.transcript-visualize-turn'), null);
});
test('an older turn’s card reads its version from the host record, never drawn live and after a reload', () => {
  resetVisualizeCardMemory();
  const call = (id, tabId, at) => ({ id, pending: false, targets: ['a.html'], label: '', tabId, at, preview: true });
  const turn1 = call('preview:cp1:a.html', 'v1', 10);
  const turn2 = call('preview:cp2:a.html', 'v1', 120);
  // The host's state: version 1 ended turn 1 (0-50 ms), version 2 turn 2 (100-150).
  const tab = {
    ...mockupTab('v1', 'a.html'),
    versions: [
      { n: 1, at: 5, turns: [{ since: 0, end: 50 }] },
      { n: 2, at: 110, turns: [{ since: 100, end: 150 }] },
    ],
  };
  // A freshly loaded renderer: nothing was drawn, no memory of either card.
  noteVisualizeCards('s1', [turn1, turn2]);
  assert.equal(visualizeCardNewest('s1', turn1), false);
  assert.equal(visualizeCardOwnVersion('s1', turn1, 2, false, tab), 1, 'the old turn stays on version 1');
  assert.equal(visualizeCardOwnVersion('s1', turn2, 2, true, tab), 2, 'the newest follows the tab');
  assert.equal(versionProducedAt(tab.versions, 200), 0, 'no turn there');
  assert.equal(globalThis.window?.localStorage?.getItem?.('mixdog.visualize.cardVersions') ?? null, null);
});
test('more than six tiles page at the card’s bottom-right', async (t) => {
  const files = Array.from({ length: 8 }, (_, index) => file(`shots/s${index}.png`, 'A'));
  const view = await mountTurn(t, { files, replyText: files.map((one) => `[s](${one.path})`).join(' ') });
  assert.equal(view.q('.transcript-visualize-title').textContent, 'Previews 8');
  assert.equal(view.qa('.transcript-visualize-tile').length, 6);
  const [prev, next] = view.qa('.transcript-visualize-page');
  assert.equal(view.q('.transcript-visualize-page-label').textContent, '1 / 2');
  assert.equal(prev.getAttribute('aria-label'), 'Previous page');
  assert.equal(next.getAttribute('aria-label'), 'Next page');
  assert.equal(prev.disabled, true);
  await view.click(next);
  assert.equal(view.qa('.transcript-visualize-tile').length, 2);
  assert.equal(view.q('.transcript-visualize-page-label').textContent, '2 / 2');
  assert.equal(view.qa('.transcript-visualize-page')[1].disabled, true);
});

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

test('preview classification is independent of applied/reverted/unknown state; state only alters badge and auto-open', () => {
  const applied = file('site/page.html', 'A', { state: 'applied' });
  const reverted = file('site/page.html', 'A', { state: 'reverted' });
  const unknown = file('site/page.html', 'A', { state: 'unknown' });
  const deletedReverted = file('site/gone.svg', 'D', { state: 'reverted' });
  const reply = 'See [page](site/page.html) and [gone](site/gone.svg).';

  const asApplied = turnPreviewFiles([applied, deletedReverted], ROOT, [], reply);
  const asReverted = turnPreviewFiles([reverted, deletedReverted], ROOT, [], reply);
  const asUnknown = turnPreviewFiles([unknown, deletedReverted], ROOT, [], reply);

  assert.deepEqual(
    asApplied.map((p) => [p.path, p.state, p.badge]),
    [['site/page.html', 'applied', 'new']]
  );
  assert.deepEqual(
    asReverted.map((p) => [p.path, p.state, p.badge]),
    [['site/page.html', 'reverted', null]],
    'reverted file keeps preview classification and drops New badge'
  );
  assert.deepEqual(
    asUnknown.map((p) => [p.path, p.state, p.badge]),
    [['site/page.html', 'unknown', null]],
    'unknown-state file keeps preview classification without assuming applied'
  );
  assert.deepEqual(turnPreviewOpenOrder(asReverted), [], 'reverted preview is not auto-opened');
  assert.deepEqual(turnPreviewOpenOrder(asApplied), [`${ROOT}/site/page.html`]);
});
