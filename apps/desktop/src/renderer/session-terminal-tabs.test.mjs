import assert from 'node:assert/strict';
import test from 'node:test';

import {
  activeSessionTerminalId,
  closeSessionTerminalTab,
  getSessionTerminalTabs,
  openSessionTerminalTab,
  releaseSessionTerminalTabs,
  selectSessionTerminalTab,
  sessionTerminalId,
} from './session-terminal-tabs.ts';
import { onTerminalCommandRequested, requestTerminalCommand } from './terminal-command-request.ts';

const collect = (terminalId) => {
  const entered = [];
  const stop = onTerminalCommandRequested(terminalId, (input) => entered.push(input));
  return { entered, stop };
};

test('a command request reopens a closed terminal and reaches the new tab', () => {
  const sid = 'tabs-reopen-command';
  closeSessionTerminalTab(sid, sessionTerminalId(sid));
  requestTerminalCommand(sid, 'pwd');
  const terminalId = activeSessionTerminalId(sid);
  assert.ok(terminalId.startsWith(`${sessionTerminalId(sid)}:`));
  const input = collect(terminalId);
  assert.deepEqual(input.entered, ['pwd\r']);
  input.stop();
  releaseSessionTerminalTabs(sid);
});

test('closing a tab or releasing its session discards commands not yet taken by the shell', () => {
  const sid = 'tabs-discard-commands';
  const first = sessionTerminalId(sid);
  requestTerminalCommand(sid, 'echo first');
  const second = openSessionTerminalTab(sid);
  requestTerminalCommand(sid, 'echo second');
  closeSessionTerminalTab(sid, second.id);
  releaseSessionTerminalTabs(sid);
  const entered = [];
  for (const id of [second.id, first]) onTerminalCommandRequested(id, (input) => entered.push(input))();
  assert.deepEqual(entered, []);
});

test('terminal command requests are delivered to the active tab', () => {
  const sid = 'tabs-route';
  const first = sessionTerminalId(sid);
  const one = collect(first);
  const second = openSessionTerminalTab(sid);
  const two = collect(second.id);
  requestTerminalCommand(sid, 'ls');
  assert.deepEqual(one.entered, []);
  assert.deepEqual(two.entered, ['ls\r']);
  selectSessionTerminalTab(sid, first);
  requestTerminalCommand(sid, 'pwd');
  assert.deepEqual(one.entered, ['pwd\r']);
  assert.deepEqual(two.entered, ['ls\r']);

  // Input for a tab whose pane is not attached yet waits for that pane.
  const third = openSessionTerminalTab(sid);
  requestTerminalCommand(sid, 'whoami');
  const late = collect(third.id);
  assert.deepEqual(late.entered, ['whoami\r']);
  for (const sub of [one, two, late]) sub.stop();
  releaseSessionTerminalTabs(sid);
});

test('terminal cwd follows the workspace root; a root change opens a new tab, never re-roots', async () => {
  const { sessionTerminalCwd, followSessionTerminalRoot } = await import('./session-terminal-tabs.ts');
  assert.equal(sessionTerminalCwd({ workspace: { cwd: 'P:.wta' }, projectPath: '/p', cwd: '/p' }), 'P:.wta');
  assert.equal(sessionTerminalCwd({ projectPath: '/p', cwd: '/p/sub' }), '/p');
  assert.equal(sessionTerminalCwd({ projectPath: null, cwd: '/own' }), '/own');
  assert.equal(sessionTerminalCwd(undefined), '');
  const sid = 'tabs-root';
  followSessionTerminalRoot(sid, '/p', false);
  const first = sessionTerminalId(sid);
  assert.equal(getSessionTerminalTabs(sid).tabs[0].cwd, '/p');
  followSessionTerminalRoot(sid, 'P:.wta');
  const moved = getSessionTerminalTabs(sid);
  assert.equal(moved.tabs.length, 2);
  assert.equal(moved.tabs[0].cwd, '/p');
  assert.equal(moved.tabs[1].cwd, 'P:.wta');
  assert.notEqual(moved.tabs[1].id, first);
  assert.equal(moved.activeId, moved.tabs[1].id);
  followSessionTerminalRoot(sid, '/p');
  const back = getSessionTerminalTabs(sid);
  assert.equal(back.tabs.length, 2);
  assert.equal(back.activeId, first);
  releaseSessionTerminalTabs(sid);
});

test('the PC and a phone show the terminals the core has', async () => {
  const [pc, phone] = await Promise.all(
    ['pc', 'phone'].map((name) => import(`./session-terminal-tabs.ts?device=${name}`))
  );
  const sid = 'tabs-shared';
  const first = sessionTerminalId(sid);
  const ids = [undefined, first];
  const row = (n) => ({ id: ids[n], terminal: { core: run, incarnation: n } });
  let run = 'run-1';
  const lists = (...rows) => {
    for (const device of [pc, phone]) device.followCoreTerminals(rows, run);
  };
  const shown = (device) => device.getSessionTerminalTabs(sid).tabs.map((tab) => tab.name ?? ids.indexOf(tab.id));
  ids.push(pc.openSessionTerminalTab(sid).id);
  pc.renameSessionTerminalTab(sid, ids[2], 'build');
  lists(row(1), row(2), { id: `${first}:9`, tab: false });
  assert.deepEqual(shown(phone), [1, 2]);

  ids.push(phone.openSessionTerminalTab(sid).id);
  lists(row(1), row(2), row(3));
  assert.deepEqual(shown(pc), [1, 'build', 3]);
  assert.equal(pc.activeSessionTerminalId(sid), ids[2]);
  ids.push(pc.openSessionTerminalTab(sid).id);
  lists(row(1), row(2), row(3), row(4));

  // The phone restarts its tab, then closes one: what the PC named keeps its name once it is there again.
  phone.endingTerminal(ids[2]);
  lists(row(1), row(3), row(4));
  assert.deepEqual(
    [shown(phone), shown(pc)],
    [
      [1, 2, 3, 4],
      [1, 3, 4],
    ]
  );
  lists(row(1), row(2), row(3), row(4));
  assert.deepEqual(shown(pc), [1, 'build', 3, 4]);
  phone.closeSessionTerminalTab(sid, ids[4]);
  lists(row(1), row(2), row(3), row(4));
  assert.deepEqual(shown(phone), [1, 2, 3], 'the list from before the close brings nothing back');
  lists(row(1), row(2), row(3));
  assert.deepEqual(shown(pc), [1, 'build', 3]);

  // A core that started again takes no tab away, and a session keeps its last one.
  run = 'run-2';
  lists(row(1));
  run = 'run-3';
  lists(row(2));
  assert.deepEqual(
    [shown(pc), shown(phone)],
    [
      [1, 'build', 3],
      [1, 2, 3],
    ]
  );
  lists(row(2), { id: 'session-terminal:alone' });
  lists(row(2));
  assert.equal(pc.getSessionTerminalTabs('alone').tabs.length, 1);
});

test('two devices that add a tab before either hears of the other each keep one of its own', async () => {
  const [pc, phone] = await Promise.all(
    ['pc-apart', 'phone-apart'].map((name) => import(`./session-terminal-tabs.ts?device=${name}`))
  );
  const sid = 'tabs-apart';
  const first = sessionTerminalId(sid);
  for (const device of [pc, phone]) device.followCoreTerminals([], 'run-1', true);
  const [onPc, onPhone] = [pc, phone].map((device) => device.openSessionTerminalTab(sid).id);
  assert.notEqual(onPc, onPhone);
  const row = (id, incarnation) => ({ id, terminal: { core: 'run-1', incarnation } });
  const third = await import('./session-terminal-tabs.ts?device=third-apart');
  const ids = [first, onPc, onPhone];
  for (const device of [pc, phone, third]) {
    device.followCoreTerminals([row(onPhone, 3), row(onPc, 2), row(first, 1)], 'run-1');
    const { tabs } = device.getSessionTerminalTabs(sid);
    assert.deepEqual(tabs.map((tab) => tab.id).sort(), [...ids].sort());
  }
  assert.deepEqual(
    third.getSessionTerminalTabs(sid).tabs.map((tab) => tab.id),
    ids,
    'a device that comes later has them in the order they were opened'
  );
});
