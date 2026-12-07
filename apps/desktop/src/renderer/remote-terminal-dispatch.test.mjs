import assert from 'node:assert/strict';
import test from 'node:test';
import { adapterWorld } from './phone-adapter-world.mjs';

// The agent's run notice reaches the phone as the app feed's `ui/openRequested{kind:'terminal'}`;
// the phone preserves shell ids while stripping PC paths (remoteTerminalRun / readRemoteTerminalRun).
test("a terminal run notice reaches the phone's listeners with shell preserved and paths stripped", async () => {
  const { api, push, settle } = await adapterWorld();
  const runs = [];
  const off = api.onTerminalRunRequested((request) => runs.push(request));
  const notice = {
    sessionId: 's1',
    terminalId: 'session-terminal:s1:2',
    tabs: [{ id: 'session-terminal:s1:2', tab: 2, shell: 'pwsh' }],
  };
  const open = (params) => push('ui/openRequested', { kind: 'terminal', ...params });

  await open(notice);
  await open({ sessionId: '' });
  await push('ui/openRequested', 'nope');
  // A malformed tab is dropped.
  await open({ sessionId: 's2', tabs: [{ id: 3, tab: 'x' }] });
  // A path in a tab is never adopted, while its shell is kept.
  await open({
    ...notice,
    tabs: [{ id: 'session-terminal:s1:2', tab: 2, shell: 'pwsh', cwd: '/secret' }],
  });
  // Two runs in the same terminal both arrive.
  await open(notice);
  await settle();
  assert.deepEqual(runs, [notice, { sessionId: 's2' }, notice, notice]);

  off();
  await open(notice);
  await settle();
  assert.equal(runs.length, 4);
});
