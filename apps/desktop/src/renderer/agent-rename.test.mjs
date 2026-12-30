// Rename in the bot, room and Lead-agent row menus: the item is offered on
// every surface, a commit calls the right backend with the trimmed name, and
// Esc / empty / unchanged names do nothing.
import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';

const wait = () => new Promise((resolve) => setTimeout(resolve, 10));

async function setup(t, answer) {
  const { window } = installTestDom(t, { expose: ['CustomEvent'] });
  const { overridePromptAction } = await import('./app-confirm.tsx');
  const asked = [];
  overridePromptAction((title, options) => {
    asked.push({ title, ...options });
    return answer.value;
  });
  t.after(() => overridePromptAction(null));
  const calls = [];
  const definition = { name: 'Watcher', description: 'Watches', body: 'Body', revision: 'rev1' };
  window.mixdogDesktop = {
    invokeCapability: async ({ capability, args }) => {
      calls.push([capability, ...args]);
      if (capability === 'getAgentDefinition') return { value: definition };
      if (capability === 'saveLeadIdentity') return { value: { created: true, name: args[0].name } };
      return { value: {} };
    },
    agentRoomAction: async (action, args) => {
      calls.push(['room', action, ...args]);
    },
  };
  return { calls, asked };
}

const handlers = { onOpen() {}, onProfile() {} };

test('a bot rename saves only the trimmed name over the stored definition', async (t) => {
  const answer = { value: '  Sentinel  ' };
  const { calls, asked } = await setup(t, answer);
  const { agentContactMenuItems } = await import('./agent-profile-actions.ts');
  const item = (name = 'Watcher') =>
    agentContactMenuItems({ agentId: 'watcher', name, mixy: false }, handlers, {}, 'sidebar').find(
      (entry) => entry.id === 'agent-rename'
    );
  item().onSelect();
  await waitFor(() => calls.length === 2);
  assert.equal(asked[0].value, 'Watcher');
  assert.equal(asked[0].maxLength, 64);
  assert.deepEqual(calls, [
    ['getAgentDefinition', 'watcher'],
    [
      'saveAgentDefinition',
      { id: 'watcher', expectedRevision: 'rev1', name: 'Sentinel', description: 'Watches', body: 'Body' },
    ],
  ]);
  for (const cancelled of [null, '', '   ', ' Watcher ']) {
    calls.length = 0;
    answer.value = cancelled;
    item().onSelect();
    await wait();
    assert.deepEqual(calls, [], `no call for ${JSON.stringify(cancelled)}`);
  }
});
