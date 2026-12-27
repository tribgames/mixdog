import test from 'node:test';
import assert from 'node:assert/strict';
import { installTestDom } from './test-support/test-dom.mjs';
import { activeSessionTerminalId, getSessionTerminalTabs, releaseSessionTerminalTabs } from './session-terminal-tabs';
import {
  clearTerminalFocusRequest,
  consumeTerminalFocus,
  handleTerminalRunRequest,
  onTerminalCommandRequested,
  onTerminalRevealRequested,
  requestTerminalCommand,
  sessionTerminalId,
} from './terminal-command-request';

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
