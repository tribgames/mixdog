import assert from 'node:assert/strict';
import test from 'node:test';

import {
  activeSessionTerminalId,
  adoptSessionTerminalTabs,
  closeSessionTerminalTab,
  followSessionTerminalRoot,
  getSessionTerminalTabs,
  openSessionTerminalTab,
  releaseSessionTerminalTabs,
  selectSessionTerminalTab,
  sessionTerminalId,
} from './session-terminal-tabs.ts';
import { loadShellProfiles } from './terminal-shell-profiles.ts';
import { onTerminalCommandRequested, requestTerminalCommand } from './terminal-command-request.ts';

const collect = (terminalId) => {
  const entered = [];
  const stop = onTerminalCommandRequested(terminalId, (input) => entered.push(input));
  return { entered, stop };
};

test('the first tab has the fixed id, each other one an id of its own', () => {
  const sid = 'tabs-ids';
  const first = sessionTerminalId(sid);
  assert.deepEqual(
    getSessionTerminalTabs(sid).tabs.map((tab) => tab.id),
    [first]
  );
  const second = openSessionTerminalTab(sid, 'pwsh');
  const third = openSessionTerminalTab(sid);
  assert.ok(second.id.startsWith(`${first}:`));
  assert.equal(second.shell, 'pwsh');
  assert.notEqual(third.id, second.id);
  assert.equal(getSessionTerminalTabs(sid).activeId, third.id);
  assert.equal(closeSessionTerminalTab(sid, second.id), second.id);
  const fourth = openSessionTerminalTab(sid);
  assert.equal(new Set([first, second.id, third.id, fourth.id]).size, 4);
  assert.deepEqual(releaseSessionTerminalTabs(sid), [first, third.id, fourth.id]);
});

test('closing the last tab leaves no tabs until explicitly reopened', () => {
  const sid = 'tabs-last';
  const first = sessionTerminalId(sid);
  assert.equal(closeSessionTerminalTab(sid, first), first);
  const { tabs, activeId } = getSessionTerminalTabs(sid);
  assert.equal(tabs.length, 0);
  assert.equal(activeId, '');
  assert.equal(closeSessionTerminalTab(sid, 'unknown'), null);
  // A closed terminal is not re-created by following the execution root.
  followSessionTerminalRoot(sid, '/p');
  assert.equal(getSessionTerminalTabs(sid).tabs.length, 0);
  const reopened = openSessionTerminalTab(sid, '', '/p');
  assert.notEqual(reopened.id, first);
  assert.equal(reopened.cwd, '/p');
  assert.equal(activeSessionTerminalId(sid), reopened.id);
  releaseSessionTerminalTabs(sid);
});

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

test('closing the active tab activates its neighbour', () => {
  const sid = 'tabs-neighbour';
  const first = sessionTerminalId(sid);
  const second = openSessionTerminalTab(sid);
  const third = openSessionTerminalTab(sid);
  closeSessionTerminalTab(sid, third.id);
  assert.equal(activeSessionTerminalId(sid), second.id);
  selectSessionTerminalTab(sid, first);
  closeSessionTerminalTab(sid, second.id);
  assert.equal(activeSessionTerminalId(sid), first);
  releaseSessionTerminalTabs(sid);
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

test('shell profiles distinguish failed, empty-ready and ready, and a failure retries', async () => {
  const previous = globalThis.window;
  let answer;
  globalThis.window = { mixdogDesktop: { termProfiles: () => answer() } };
  try {
    answer = () => Promise.reject(new Error('ipc'));
    assert.deepEqual(await loadShellProfiles(), { status: 'failed' });
    answer = () => Promise.resolve(null);
    assert.deepEqual(await loadShellProfiles(), { status: 'failed' });
    answer = () => Promise.resolve([]);
    assert.deepEqual(await loadShellProfiles(), { status: 'ready', profiles: [] });
    const list = [{ id: 'pwsh', label: 'PowerShell', path: 'pwsh', default: true }];
    answer = () => Promise.resolve(list);
    assert.deepEqual(await loadShellProfiles(), { status: 'ready', profiles: list });
    answer = () => Promise.reject(new Error('cached answer must win'));
    assert.deepEqual(await loadShellProfiles(), { status: 'ready', profiles: list });
  } finally {
    globalThis.window = previous;
  }
});

test('terminal cwd follows the workspace root; a root change opens a new tab, never re-roots', async () => {
  const { resolveTerminalCwd, followSessionTerminalRoot } = await import('./session-terminal-tabs.ts');
  assert.equal(resolveTerminalCwd('P:.wta', '/p'), 'P:.wta');
  assert.equal(resolveTerminalCwd(null, '/p'), '/p');
  assert.equal(resolveTerminalCwd('', ''), null);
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

test('a tab added where the core takes three digits only has an id it takes, never one known here', async () => {
  const older = await import('./session-terminal-tabs.ts?device=older-core');
  const sid = 'tabs-older';
  const first = sessionTerminalId(sid);
  const listed = Array.from({ length: 900 }, (_, index) => ({ id: `${first}:${index + 2}` }));
  // The page was on a core that takes any number, and is on an older one now.
  older.followCoreTerminals([], 'run-1', true);
  older.followCoreTerminals(listed, 'run-2');
  const made = Array.from({ length: 98 }, () => older.openSessionTerminalTab(sid).id);
  for (const id of made) assert.match(id, new RegExp(`^${first}:[1-9]\\d{0,2}$`));
  assert.equal(new Set([...made, ...listed.map((row) => row.id)]).size, 998);
});

test("adopting main's terminals adds the missing tabs in order with their shells, keeps an existing tab's shell, and keeps the active tab", () => {
  const sid = 'tabs-adopt';
  const first = sessionTerminalId(sid);
  adoptSessionTerminalTabs(sid, [
    { id: `${first}:3`, tab: 3, shell: 'git-bash', cwd: '/c' },
    { id: first, tab: 1, shell: 'pwsh', cwd: '/a' },
    { id: `${first}:3`, tab: 3 },
    { id: 'session-terminal:other', tab: 2 },
    { id: `${first}:0`, tab: 0 },
  ]);
  const { tabs, activeId } = getSessionTerminalTabs(sid);
  assert.deepEqual(
    tabs.map((tab) => [tab.id, tab.shell, tab.cwd]),
    [
      [first, '', undefined],
      [`${first}:3`, 'git-bash', '/c'],
    ]
  );
  assert.equal(activeId, first);
  releaseSessionTerminalTabs(sid);
});
