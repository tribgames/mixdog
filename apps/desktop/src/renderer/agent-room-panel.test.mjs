// The room panel's settings: the core's answer to a change is what it shows, and the catalog read after it.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const ROOM = {
  id: 'r1',
  name: 'Launch',
  members: ['gh', 'rel'],
  memberNames: { gh: 'GitHub', rel: 'Release' },
  maxRounds: 3,
  maxMessages: 10,
  shareTools: false,
};

async function mount(t) {
  const { window, document, root } = installTestDom(t, {
    rootId: 'root',
    expose: ['navigator', 'HTMLElement', 'Node', 'Event', 'CustomEvent'],
  });
  window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  const updates = [];
  window.mixdogDesktop = {
    rendererDiagnostic() {},
    agentRoomAction(action, args) {
      const answer = Promise.withResolvers();
      updates.push({ action, args, ...answer });
      return answer.promise;
    },
  };
  let reads = 0;
  window.addEventListener('mixdog:sessions-refresh', () => (reads += 1));
  const { publishAgentRooms } = await import('./agent-room-store.ts');
  const { AgentRoomPanel } = await import('./AgentRoomPanel.tsx');
  const deliver = (room) => act(async () => publishAgentRooms([{ id: 's1', agentRoom: room }]));
  t.after(() => publishAgentRooms([]));
  await deliver(ROOM);
  await act(async () => root.render(React.createElement(AgentRoomPanel, { sessionId: 's1', active: true })));
  const share = () => document.querySelector('[role="switch"]');
  return { updates, deliver, share, reads: () => reads, press: () => act(async () => share().click()) };
}

test('a stored change shows from the core’s answer on, before any catalog arrives, and the catalog is read again', async (t) => {
  const { updates, share, press, reads } = await mount(t);
  await press();
  assert.deepEqual(updates[0].args, ['r1', { shareTools: true }]);
  assert.equal(share().checked, true);
  await act(async () => updates[0].resolve({ ...ROOM, shareTools: true }));
  assert.deepEqual([share().checked, share().disabled, share().ariaDisabled], [true, false, null]);
  assert.equal(reads(), 1);
});

test('what another device or a restarted core made of it since is shown, though the catalog reads as it did before', async (t) => {
  const { updates, deliver, share, press } = await mount(t);
  await press();
  await act(async () => updates[0].resolve({ ...ROOM, shareTools: true }));
  await deliver({ ...ROOM });
  assert.deepEqual([share().checked, share().disabled], [false, false]);
  await press();
  assert.deepEqual(updates[1].args, ['r1', { shareTools: true }], 'and the next press asks for the change again');
});

test('a refused change goes back at once', async (t) => {
  const { updates, share, press } = await mount(t);
  await press();
  await act(async () => updates[0].reject(new Error('refused')));
  assert.deepEqual([share().checked, share().disabled], [false, false]);
});
