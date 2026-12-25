import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act, useEffect } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import MarkdownAstBody from './MarkdownAstBody';
import { parseMarkdownToHast } from './markdown-ast';
import { MarkdownSessionContext } from './MarkdownLink';
import { activeSessionTerminalId, getSessionTerminalTabs, releaseSessionTerminalTabs } from './session-terminal-tabs';
import {
  clearTerminalFocusRequest,
  consumeTerminalFocus,
  handleTerminalRunRequest,
  onTerminalCommandRequested,
  onTerminalRevealRequested,
  registerActiveTerminalFocus,
  requestTerminalCommand,
  requestTerminalFocus,
  revealSessionTerminalTab,
  sessionTerminalId,
  terminalCommandInput,
} from './terminal-command-request';

const CopyControl = () => null;

test('a command enters each line in turn and ends with Enter', () => {
  assert.equal(terminalCommandInput('npm test'), 'npm test\r');
  assert.equal(terminalCommandInput('cd app\r\nnpm test\n\n'), 'cd app\rnpm test\r');
});

test('a command reveals the session terminal and waits until that terminal takes it', () => {
  const revealed = [];
  const stopReveal = onTerminalRevealRequested((sessionId) => revealed.push(sessionId));
  try {
    requestTerminalCommand('sess-1', 'npm test');
    requestTerminalCommand('sess-1', 'git status');
    assert.deepEqual(revealed, ['sess-1', 'sess-1']);
    const entered = [];
    const stop = onTerminalCommandRequested(sessionTerminalId('sess-1'), (input) => entered.push(input));
    assert.deepEqual(entered, ['npm test\r', 'git status\r']);
    requestTerminalCommand('sess-1', 'ls');
    assert.deepEqual(entered, ['npm test\r', 'git status\r', 'ls\r']);
    stop();
    // Another session's terminal never receives it; blank commands are ignored.
    const other = [];
    requestTerminalCommand('sess-1', '   ');
    onTerminalCommandRequested(sessionTerminalId('sess-2'), (input) => other.push(input))();
    assert.deepEqual(other, []);
  } finally {
    stopReveal();
  }
});

test('a command sent over a phone’s stored view reaches no terminal later', async (t) => {
  installTestDom(t);
  const { markStoredViewShown, setRemoteConnectionState } = await import('./remote-connection-state');
  setRemoteConnectionState('connecting');
  markStoredViewShown();
  requestTerminalCommand('sess-stored', 'npm test');
  setRemoteConnectionState('connected');
  const entered = [];
  onTerminalCommandRequested(sessionTerminalId('sess-stored'), (input) => entered.push(input))();
  assert.deepEqual(entered, []);
});

test('only shell code blocks in a session get a Run control, which sends the code', async (t) => {
  const { dom, root } = installTestDom(t, { rootId: 'root' });
  const revealed = [];
  const stopReveal = onTerminalRevealRequested((sessionId) => revealed.push(sessionId));
  t.after(stopReveal);
  const text = ['```powershell\nGet-ChildItem\n```', '```js\nconsole.log(1)\n```'].join('\n\n');
  const render = (sessionId) =>
    act(async () => {
      root.render(
        React.createElement(
          MarkdownSessionContext.Provider,
          { value: sessionId },
          React.createElement(MarkdownAstBody, { root: parseMarkdownToHast(text), copyControl: CopyControl })
        )
      );
    });
  await render('');
  assert.equal(dom.window.document.querySelectorAll('.markdown-code-run').length, 0);
  await render('sess-run');
  const buttons = dom.window.document.querySelectorAll('.markdown-code-run');
  assert.equal(buttons.length, 1);
  await act(async () => {
    buttons[0].dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true }));
  });
  assert.deepEqual(revealed, ['sess-run']);
  const entered = [];
  onTerminalCommandRequested(sessionTerminalId('sess-run'), (input) => entered.push(input))();
  assert.deepEqual(entered, ['Get-ChildItem\r']);
});

test('Run controls follow a terminal host registered after the first render', async (t) => {
  const { dom, root } = installTestDom(t, { rootId: 'root' });
  const ast = parseMarkdownToHast('```powershell\nGet-ChildItem\n```');
  function Host({ enabled }) {
    useEffect(() => {
      if (enabled) return onTerminalRevealRequested(() => {});
    }, [enabled]);
    return React.createElement(
      MarkdownSessionContext.Provider,
      { value: 'sess-late-host' },
      React.createElement(MarkdownAstBody, { root: ast, copyControl: CopyControl })
    );
  }
  const render = (enabled) => act(async () => root.render(React.createElement(Host, { enabled })));
  const buttons = () => dom.window.document.querySelectorAll('.markdown-code-run').length;

  await render(true);
  assert.equal(buttons(), 1);
  await render(false);
  assert.equal(buttons(), 0);
  await render(true);
  assert.equal(buttons(), 1);
});

test('an agent run quietly adopts tabs with their shells without opening the dock, switching tabs, or focusing', () => {
  const sid = 'sess-agent-tabs';
  const first = sessionTerminalId(sid);
  const revealed = [];
  const stopReveal = onTerminalRevealRequested((sessionId) => revealed.push(sessionId));
  clearTerminalFocusRequest();
  try {
    // This device only knows tab 1 (OS default shell); core runs tabs 1 and 3 and ran the command in 3.
    assert.deepEqual(
      getSessionTerminalTabs(sid).tabs.map((tab) => tab.id),
      [first]
    );
    handleTerminalRunRequest({
      sessionId: sid,
      terminalId: `${first}:3`,
      tabs: [
        { id: first, tab: 1, shell: 'pwsh', cwd: '/a' },
        { id: `${first}:3`, tab: 3, shell: 'git-bash', cwd: '/c' },
      ],
    });
    assert.deepEqual(
      getSessionTerminalTabs(sid).tabs.map((tab) => ({ id: tab.id, shell: tab.shell, cwd: tab.cwd })),
      [
        { id: first, shell: '', cwd: undefined },
        { id: `${first}:3`, shell: 'git-bash', cwd: '/c' },
      ]
    );
    assert.equal(activeSessionTerminalId(sid), first, 'active tab stays unchanged');
    assert.deepEqual(revealed, [], 'dock is never opened');
    assert.equal(consumeTerminalFocus(`${first}:3`), false, 'terminal focus is never requested');
    assert.equal(consumeTerminalFocus(first), false, 'existing tab is not focused either');
    // No command is queued for a pane: the process already has it.
    const entered = [];
    onTerminalCommandRequested(`${first}:3`, (input) => entered.push(input))();
    assert.deepEqual(entered, []);
    // A tab never lists a foreign or mismatched terminal.
    handleTerminalRunRequest({
      sessionId: sid,
      terminalId: 'session-terminal:other',
      tabs: [{ id: 'session-terminal:other', tab: 1 }],
    });
    assert.deepEqual(
      getSessionTerminalTabs(sid).tabs.map((tab) => tab.id),
      [first, `${first}:3`]
    );
  } finally {
    stopReveal();
    clearTerminalFocusRequest();
    releaseSessionTerminalTabs(sid);
  }
});

test('a user reveal (e.g. clicking Terminal · View) adopts tabs, selects the target tab, focuses it, and reveals the dock', () => {
  const sid = 'sess-user-reveal';
  const first = sessionTerminalId(sid);
  const revealed = [];
  const stopReveal = onTerminalRevealRequested((sessionId) => revealed.push(sessionId));
  clearTerminalFocusRequest();
  try {
    revealSessionTerminalTab(sid, `${first}:2`, [
      { id: first, tab: 1, shell: 'pwsh' },
      { id: `${first}:2`, tab: 2, shell: 'cmd', cwd: '/c' },
    ]);
    assert.equal(activeSessionTerminalId(sid), `${first}:2`);
    assert.deepEqual(revealed, [sid]);
    assert.equal(consumeTerminalFocus(`${first}:2`), true, 'explicit user reveal requests focus once');
    assert.equal(consumeTerminalFocus(`${first}:2`), false, 'focus request is consumed once');
  } finally {
    stopReveal();
    clearTerminalFocusRequest();
    releaseSessionTerminalTabs(sid);
  }
});

test('terminal focus requests focus a mounted active pane immediately or queue once until mount, and clear on dismiss', () => {
  const sid = 'sess-focus-gate';
  const first = sessionTerminalId(sid);
  clearTerminalFocusRequest();
  try {
    assert.equal(consumeTerminalFocus(first), false, 'no focus without user action');
    requestTerminalFocus(sid, first);
    clearTerminalFocusRequest(sid);
    assert.equal(consumeTerminalFocus(first), false, 'clearing drops an unconsumed focus request');

    requestTerminalFocus(sid, first);
    assert.equal(consumeTerminalFocus(first), true);
    assert.equal(consumeTerminalFocus(first), false);

    let focused = 0;
    const stop = registerActiveTerminalFocus(first, () => {
      focused += 1;
    });
    try {
      requestTerminalFocus(sid);
      assert.equal(focused, 1, 'an already active pane is focused synchronously');
      assert.equal(consumeTerminalFocus(first), false, 'synchronous focus leaves nothing pending');
    } finally {
      stop();
    }
  } finally {
    clearTerminalFocusRequest();
    releaseSessionTerminalTabs(sid);
  }
});
