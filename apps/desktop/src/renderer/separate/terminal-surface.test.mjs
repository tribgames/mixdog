// The terminal in a window of its own starts in the folder it would start in beside its conversation.
import assert from 'node:assert/strict';
import test, { mock } from 'node:test';
import React, { act, useEffect } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

/** The folder of each shell the shown terminal asked for, in order. */
const asked = [];
mock.module('../TerminalPane.tsx', {
  defaultExport: function TerminalPane({ cwd }) {
    useEffect(() => void asked.push(cwd), [cwd]);
    return null;
  },
  namedExports: { terminalPaintsAtOnce: () => false, disposeTerminalPane: async () => {} },
});

test('a terminal taken out before it had a tab starts in the folder the conversation works in, and so does each new tab', async (t) => {
  const { window, document, root } = installTestDom(t, {
    rootId: 'root',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'MutationObserver', 'Event', 'CustomEvent'],
  });
  const sessionId = 'taken-out';
  const inWorktree = (cwd) => {
    const workspace = { cwd, projectPath: 'C:\\work\\app' };
    return { id: sessionId, title: 'Task', classification: 'task', projectPath: 'C:\\work\\app', workspace };
  };
  const list = Promise.withResolvers();
  let push;
  window.mixdogDesktop = {
    listSessions: () => list.promise,
    subscribeSessions: (listener) => {
      push = listener;
      return () => {};
    },
  };
  const { terminalSurface } = await import('./terminal-surface.tsx');
  const { terminalPaneModule } = await import('../lazy-widgets.ts');
  const { getSessionTerminalTabs } = await import('../session-terminal-tabs.ts');
  const step = (run) =>
    act(async () => {
      run();
      await terminalPaneModule.load();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  const newTab = () => step(() => document.querySelector('.browser-tab-new').click());

  const part = { kind: 'terminal', sessionId };
  const handover = await terminalSurface.collect(part);
  await step(() => root.render(React.createElement(terminalSurface.Surface, { part, handover, onClose() {} })));
  assert.deepEqual(asked, [], 'no shell in a folder nobody named');
  await step(() => list.resolve([inWorktree('C:\\wt\\a')]));
  assert.deepEqual(asked, ['C:\\wt\\a']);
  await newTab();
  assert.deepEqual(asked, ['C:\\wt\\a', 'C:\\wt\\a']);

  await step(() => push([inWorktree('C:\\wt\\b')]));
  await newTab();
  assert.deepEqual(
    getSessionTerminalTabs(sessionId).tabs.map((tab) => tab.cwd),
    ['C:\\wt\\a', 'C:\\wt\\a', 'C:\\wt\\b'],
    'the tabs there keep their folder'
  );
});
