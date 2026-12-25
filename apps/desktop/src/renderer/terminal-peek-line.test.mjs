import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { JSDOM } from 'jsdom';

import {
  activeSessionTerminalId,
  getSessionTerminalTabs,
  releaseSessionTerminalTabs,
} from './session-terminal-tabs.ts';
import { handleTerminalRunRequest, onTerminalRevealRequested } from './terminal-command-request.ts';
import { applyTerminalActivity } from './terminal-activity-store.ts';
import { useSessionCatalog } from './app-session-catalog.ts';
import { isLatestTerminalRun, releaseSessionTerminalRuns, useSessionTerminalRunsHold } from './terminal-run-status.ts';
import { PaneDockToggles } from './pane-dock-toggles.tsx';
import { desktopToolActivityTerminalRuns } from './transcript-tool-core.ts';
import { TerminalPeekLines } from './terminal-peek-line.tsx';
import { ToolActivityGroup } from './TranscriptView.tsx';
import { itemRows, mergeToolRows } from '../../../../packages/protocol-client/src/rows.ts';
import { mountTranscriptPane } from './test-support/transcript-pane.mjs';

const run = (id, command, result) => ({
  kind: 'tool',
  id,
  name: 'terminal',
  args: { action: 'run', command },
  result,
  completedAt: 1,
});
const REPLY = (terminalId) =>
  `Terminal run: ${terminalId} · 2 pwsh running C:\\work · cursor=42\nCommand sent to the side terminal.\nThe terminal is running in the background; no pane shows it right now.`;

test('only a run whose reply names its terminal leaves a card; a pending call leaves none', () => {
  const items = [
    run('a', 'npm test', REPLY('session-terminal:sess-1:2')),
    { ...run('b', 'ls', 'Error: no terminal tab 5'), isError: true },
    {
      kind: 'tool',
      id: 'c',
      name: 'terminal',
      args: { action: 'read', tab: 1 },
      result: 'Terminal: x',
      completedAt: 1,
    },
    { kind: 'tool', id: 'd', name: 'terminal', args: { action: 'run', command: 'pwd' }, completedAt: 0 },
  ];
  assert.deepEqual(desktopToolActivityTerminalRuns(items), [
    { id: 'a', command: 'npm test', terminalId: 'session-terminal:sess-1:2' },
  ]);
  // A reply without a terminal id (an odd result) is not a started run either.
  assert.deepEqual(desktopToolActivityTerminalRuns([run('e', 'ls', 'ok')]), []);
  // Rust core's `Terminal run: tab N` reply resolves to the session's tab id.
  const coreReply =
    'Terminal run: tab 2 · 2 pwsh running C:\\work · cursor=42\nCommand sent to the side terminal.\nThe terminal was not shown to the user.';
  assert.deepEqual(desktopToolActivityTerminalRuns([run('f', 'cargo test', coreReply)], 'sess-1'), [
    { id: 'f', command: 'cargo test', terminalId: 'session-terminal:sess-1:2' },
  ]);
  assert.deepEqual(desktopToolActivityTerminalRuns([run('g', 'ls', coreReply.replace('tab 2', 'tab 1'))], 'sess-1'), [
    { id: 'g', command: 'ls', terminalId: 'session-terminal:sess-1' },
  ]);
  assert.deepEqual(
    desktopToolActivityTerminalRuns([run('h', 'cargo test', coreReply)], ''),
    [],
    'without a session a tab reply names no terminal, so no run is recorded'
  );
});

async function withPeekDom(body) {
  const dom = new JSDOM('<!doctype html><html><body><div id="root"></div></body></html>', { url: 'http://localhost/' });
  const previous = new Map(
    [
      'window',
      'document',
      'navigator',
      'IS_REACT_ACT_ENVIRONMENT',
      'requestAnimationFrame',
      'cancelAnimationFrame',
    ].map((key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)])
  );
  Object.defineProperty(globalThis, 'window', { configurable: true, value: dom.window });
  Object.defineProperty(globalThis, 'document', { configurable: true, value: dom.window.document });
  Object.defineProperty(globalThis, 'navigator', { configurable: true, value: dom.window.navigator });
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  // The running verb's shimmer keeps its sweep in step on animation frames, which a test never paints.
  globalThis.requestAnimationFrame = () => 0;
  globalThis.cancelAnimationFrame = () => {};
  dom.window.document.getAnimations = () => [];
  dom.window.mixdogDesktop = {};
  const sid = 'sess-1';
  const root = createRoot(dom.window.document.getElementById('root'));
  try {
    const items = [run('a', 'npm test', REPLY(`session-terminal:${sid}:2`))];
    await body({ dom, root, sid, items });
  } finally {
    releaseSessionTerminalTabs(sid);
    await act(async () => root.unmount());
    for (const [key, descriptor] of previous) {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else delete globalThis[key];
    }
    dom.window.close();
  }
}

const peekCard = (dom) => dom.window.document.querySelector('.transcript-terminal-peek');

async function openGroup(dom) {
  const header = dom.window.document.querySelector('.tool-activity-header');
  await act(async () => header.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true })));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 5)));
}

async function subscribeReveal(revealed) {
  let stop = () => {};
  await act(async () => {
    stop = onTerminalRevealRequested((sessionId) => revealed.push(sessionId));
  });
  return () => act(async () => stop());
}

test('no card is shown while no dock can be revealed', () =>
  withPeekDom(async ({ dom, root, sid, items }) => {
    await act(async () => root.render(React.createElement(TerminalPeekLines, { items, sessionId: sid })));
    assert.equal(peekCard(dom), null);
  }));

test('a run\'s row in the tool group shows its state and "View", which opens the dock on the run\'s tab', () =>
  withPeekDom(async ({ dom, root, sid, items }) => {
    const revealed = [];
    const unsubscribe = await subscribeReveal(revealed);
    const terminalId = `session-terminal:${sid}:2`;
    try {
      await act(async () => root.render(React.createElement(ToolActivityGroup, { items, disclosureScope: sid })));
      assert.equal(peekCard(dom), null, 'the run is its row, not a separate line');
      await openGroup(dom);
      const row = () => dom.window.document.querySelector('.tool-activity-item-header');
      const dot = () => row().querySelector('.terminal-run-dot');
      const view = row().querySelector('.tool-activity-item-view');
      assert.equal(view.textContent, 'View');
      assert.equal(view.getAttribute('aria-label'), 'View terminal: npm test');
      assert.equal(dot(), null, 'no dot while the terminal says nothing');

      await act(async () => applyTerminalActivity({ id: terminalId, state: 'running' }));
      assert.ok(dot().classList.contains('is-running'));
      assert.equal(dot().getAttribute('aria-label'), 'Running a command in the terminal.');
      assert.ok(row().querySelector('[data-component="text-shimmer"]'), 'the verb shines while it runs');

      await act(async () => applyTerminalActivity({ id: terminalId, state: 'finished' }));
      assert.ok(dot().classList.contains('is-finished'));
      assert.equal(row().querySelector('.tool-activity-item-result').textContent, 'Done');

      assert.equal(activeSessionTerminalId(sid), `session-terminal:${sid}`);
      await act(async () => view.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true })));
      assert.deepEqual(revealed, [sid]);
      assert.equal(activeSessionTerminalId(sid), terminalId);
      assert.deepEqual(
        getSessionTerminalTabs(sid).tabs.map((tab) => tab.n),
        [1, 2]
      );
      assert.equal(row().getAttribute('aria-expanded'), null, '"View" does not toggle the row');
    } finally {
      await act(async () => applyTerminalActivity({ id: terminalId, state: null }));
      await unsubscribe();
    }
  }));

test('a later run in the same terminal leaves the earlier row finished', () =>
  withPeekDom(async ({ dom, root, sid }) => {
    const unsubscribe = await subscribeReveal([]);
    const terminalId = `session-terminal:${sid}`;
    const reply = REPLY(terminalId);
    const items = [
      { ...run('first', 'npm run build', reply), at: 1_000 },
      { ...run('second', 'npm test', reply), at: 2_000 },
    ];
    try {
      // The core's run notice adopts the terminal's tab on this device.
      await act(async () => handleTerminalRunRequest({ sessionId: sid, terminalId }));
      await act(async () => root.render(React.createElement(ToolActivityGroup, { items, disclosureScope: sid })));
      await openGroup(dom);
      await act(async () => applyTerminalActivity({ id: terminalId, state: 'running' }));
      const dots = [...dom.window.document.querySelectorAll('.terminal-run-dot')].map((dot) => dot.className);
      assert.deepEqual(dots, ['terminal-run-dot is-finished', 'terminal-run-dot is-running']);
    } finally {
      await act(async () => applyTerminalActivity({ id: terminalId, state: null }));
      await unsubscribe();
    }
  }));

test('rows mounted before their terminal tab is adopted record their runs once it is', () =>
  withPeekDom(async ({ dom, root, sid }) => {
    const unsubscribe = await subscribeReveal([]);
    const terminalId = `session-terminal:${sid}:2`;
    const reply = REPLY(terminalId);
    const items = [
      { ...run('late-first', 'npm run build', reply), at: 1_000 },
      { ...run('late-second', 'npm test', reply), at: 2_000 },
    ];
    const dots = () => [...dom.window.document.querySelectorAll('.terminal-run-dot')].map((dot) => dot.className);
    try {
      await act(async () => root.render(React.createElement(ToolActivityGroup, { items, disclosureScope: sid })));
      await openGroup(dom);
      await act(async () => applyTerminalActivity({ id: terminalId, state: 'running' }));
      await act(async () => handleTerminalRunRequest({ sessionId: sid, terminalId }));
      assert.deepEqual(dots(), ['terminal-run-dot is-finished', 'terminal-run-dot is-running']);
    } finally {
      await act(async () => applyTerminalActivity({ id: terminalId, state: null }));
      await unsubscribe();
    }
  }));

test("the dock's terminal button carries the agent's unseen run until the terminal is opened", () =>
  withPeekDom(async ({ dom, root, sid }) => {
    const terminalId = `session-terminal:${sid}`;
    const descriptors = new Map([['terminal', { icon: () => null, label: 'Terminal' }]]);
    const render = (activeRoot) =>
      act(async () =>
        root.render(
          React.createElement(PaneDockToggles, {
            groups: [['terminal']],
            descriptors,
            activeRoot,
            sessionBound: true,
            sessionId: sid,
            onSelect() {},
            onClose() {},
          })
        )
      );
    const dot = () => dom.window.document.querySelector('[data-view="terminal"] .pane-dock-dot');
    try {
      await render(null);
      assert.equal(dot(), null);
      await act(async () => handleTerminalRunRequest({ sessionId: sid, terminalId }));
      await act(async () => applyTerminalActivity({ id: terminalId, state: 'running' }));
      assert.ok(dot().classList.contains('is-running'));
      assert.equal(dot().getAttribute('aria-label'), 'Running a command in the terminal.');
      await act(async () => applyTerminalActivity({ id: terminalId, state: 'finished' }));
      assert.ok(dot().classList.contains('is-finished'));
      // Opening the terminal clears it, and closing it again does not bring it back.
      await render('terminal');
      assert.equal(dot(), null);
      await render(null);
      assert.equal(dot(), null);
    } finally {
      await act(async () => applyTerminalActivity({ id: terminalId, state: null }));
    }
  }));

test('a draft session has no dock to open, so no card', () =>
  withPeekDom(async ({ dom, root, items }) => {
    const unsubscribe = await subscribeReveal([]);
    try {
      await act(async () => root.render(React.createElement(TerminalPeekLines, { items, sessionId: 'new-task' })));
      assert.equal(peekCard(dom), null);
    } finally {
      await unsubscribe();
    }
  }));

test("a deleted session's rows keep their state while its transcript stays, and its runs go when it leaves", () =>
  withPeekDom(async ({ dom, root }) => {
    const unsubscribe = await subscribeReveal([]);
    const sid = 'sess-deleted-shown';
    const terminalId = `session-terminal:${sid}`;
    const reply = REPLY(terminalId);
    const items = [
      { ...run('gone-first', 'npm run build', reply), at: 1_000 },
      { ...run('gone-second', 'npm test', reply), at: 2_000 },
    ];
    function Transcript() {
      useSessionTerminalRunsHold(sid);
      return React.createElement(ToolActivityGroup, { items, disclosureScope: sid });
    }
    const dots = () => [...dom.window.document.querySelectorAll('.terminal-run-dot')].map((dot) => dot.className);
    try {
      await act(async () => root.render(React.createElement(Transcript)));
      await openGroup(dom);
      await act(async () => applyTerminalActivity({ id: terminalId, state: 'running' }));
      assert.deepEqual(dots(), ['terminal-run-dot is-finished', 'terminal-run-dot is-running']);
      await act(async () => releaseSessionTerminalRuns(sid));
      assert.deepEqual(dots(), ['terminal-run-dot is-finished', 'terminal-run-dot is-running']);
      assert.equal(isLatestTerminalRun(sid, terminalId, 'gone-first'), false);
      await act(async () => root.render(null));
      assert.ok(isLatestTerminalRun(sid, terminalId, 'gone-first'), 'the runs went with the last transcript');
    } finally {
      await act(async () => applyTerminalActivity({ id: terminalId, state: null }));
      releaseSessionTerminalTabs(sid);
      await unsubscribe();
    }
  }));

test("a deleted session's transcript shown again records its runs again, and they go each time its last one leaves", () =>
  withPeekDom(async ({ dom, root }) => {
    const unsubscribe = await subscribeReveal([]);
    const sid = 'sess-deleted-again';
    const terminalId = `session-terminal:${sid}`;
    const reply = REPLY(terminalId);
    const items = [
      { ...run('again-first', 'npm run build', reply), at: 1_000 },
      { ...run('again-second', 'npm test', reply), at: 2_000 },
    ];
    const deletedListeners = new Set();
    let listed = [];
    dom.window.mixdogDesktop = {
      subscribeSessionDeleted(listener) {
        deletedListeners.add(listener);
        return () => deletedListeners.delete(listener);
      },
      listSessions: async () => listed,
    };
    let catalog;
    function Catalog() {
      catalog = useSessionCatalog(() => {});
      return null;
    }
    function Transcript() {
      useSessionTerminalRunsHold(sid);
      return React.createElement(ToolActivityGroup, { items, disclosureScope: sid });
    }
    const show = async (shown) => {
      await act(async () =>
        root.render(
          React.createElement(
            React.Fragment,
            null,
            React.createElement(Catalog),
            shown ? React.createElement(Transcript) : null
          )
        )
      );
      // The group's open state outlives a remount; its rows record their runs once they show.
      if (shown && !dom.window.document.querySelector('.tool-activity-item-header')) await openGroup(dom);
    };
    const firstIsLatest = () => isLatestTerminalRun(sid, terminalId, 'again-first');
    try {
      await show(true);
      assert.equal(firstIsLatest(), false);
      // The core deletes the session, and the window lets go of what it held (onSessionDeleted).
      await act(async () => {
        for (const listener of [...deletedListeners]) listener(sid);
        releaseSessionTerminalRuns(sid);
      });
      await show(false);
      assert.ok(firstIsLatest(), 'the runs went with the last transcript');
      // The host chat comes back to the deleted sub-agent's panel, kept on purpose, and its rows show again.
      await show(true);
      assert.equal(firstIsLatest(), false, 'its rows recorded the runs again');
      await show(false);
      assert.ok(firstIsLatest(), 'they went again with the last transcript');
      // A thread of the same id listed again is live: no mark of the deletion is left to drop its runs.
      listed = [{ id: sid, title: sid, preview: 'p', archived: false }];
      await act(async () => void (await catalog.refreshSessions()));
      await show(true);
      await show(false);
      assert.equal(firstIsLatest(), false, 'a live session keeps its runs');
    } finally {
      await act(async () => applyTerminalActivity({ id: terminalId, state: null }));
      releaseSessionTerminalTabs(sid);
      await unsubscribe();
    }
  }));

const CORE_REPLY =
  'Terminal run: tab 2 · 2 pwsh running C:\\work · cursor=42\nCommand sent to the side terminal. Read its output with action=read tab=2 since=42.';
const RUN_ARGS = { action: 'run', command: './set-password.ps1', wait_ms: 2000 };
const CORE_CALLS = [
  ['called directly', 'terminal', RUN_ARGS],
  ['through call_tool', 'call_tool', { name: 'terminal', arguments: RUN_ARGS }],
];
/** The rows a transcript makes of the core's `terminal` card: a running or finished live one, or the restored one. */
const coreRows = (name, input, { live, done }) =>
  mergeToolRows(
    itemRows({
      type: 'toolCall',
      id: `run-${name}`,
      name,
      input,
      run: {
        callId: 'call-1',
        startedAt: 10,
        ...(done ? { result: CORE_REPLY, completedCount: 1, completedAt: 20 } : {}),
        ...(live ? { live: true } : {}),
      },
      meta: { at: 10, status: done ? 'completed' : 'inProgress' },
    })
  );

for (const [how, name, input] of CORE_CALLS) {
  test(`a bot chat shows the line of a terminal run ${how}, live and restored, and it opens the run's tab`, async (t) => {
    const revealed = [];
    t.after(onTerminalRevealRequested((sessionId) => revealed.push(sessionId)));
    t.after(() => releaseSessionTerminalTabs('s1'));
    const view = await mountTranscriptPane(t, { agentMode: true });
    const before = [
      { kind: 'user', id: 'u', text: 'go', at: 1 },
      { kind: 'assistant', id: 'a0', text: 'first', at: 5 },
    ];
    const after = [
      { kind: 'assistant', id: 'a1', text: 'second', at: 30 },
      { kind: 'turndone', id: 'd', status: 'done', elapsedMs: 30, at: 31, finalAssistantId: 'a1' },
    ];
    const lines = () => [...view.document.querySelectorAll('.transcript-terminal-peek')];
    await view.render({ items: [...before, ...coreRows(name, input, { live: true, done: false })], busy: true });
    assert.equal(lines().length, 0, 'a call still running has no tab yet');
    await view.render({ items: [...before, ...coreRows(name, input, { live: true, done: true })], busy: true });
    assert.deepEqual(
      lines().map((line) => line.textContent),
      ['Terminal·./set-password.ps1·View']
    );
    await view.render({ items: [...before, ...coreRows(name, input, { live: false, done: true }), ...after] });
    assert.equal(lines().length, 1);
    await act(async () => lines()[0].dispatchEvent(new view.dom.window.MouseEvent('click', { bubbles: true })));
    assert.deepEqual(revealed, ['s1']);
    assert.equal(activeSessionTerminalId('s1'), 'session-terminal:s1:2');
  });

  test(`a conversation's tool group ends the row of a terminal run ${how} with "View"`, () =>
    withPeekDom(async ({ dom, root, sid }) => {
      const revealed = [];
      const unsubscribe = await subscribeReveal(revealed);
      const items = coreRows(name, input, { live: true, done: true });
      try {
        await act(async () => root.render(React.createElement(ToolActivityGroup, { items, disclosureScope: sid })));
        await openGroup(dom);
        const view = dom.window.document.querySelector('.tool-activity-item-view');
        await act(async () => view.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true })));
        assert.deepEqual(revealed, [sid]);
        assert.equal(activeSessionTerminalId(sid), `session-terminal:${sid}:2`);
      } finally {
        await unsubscribe();
      }
    }));
}
