import assert from 'node:assert/strict';
import test from 'node:test';

import { withSectionCapabilities } from './section-capability-lane.ts';

const entry = (section, key, value) => ({ section, key, revision: 1, value });

function fakeProtocol(entries) {
  const watchers = new Map();
  const calls = [];
  const protocol = {
    status: 'ready',
    snapshot: () => ({ status: 'ready', entries }),
    call: async (method, params) => void calls.push([method, params]),
    watchSection(section, listener) {
      const set = watchers.get(section) ?? new Set();
      watchers.set(section, set.add(listener));
      return () => set.delete(listener);
    },
  };
  const publish = (added) => {
    entries.push(added);
    [...(watchers.get(added.section) ?? [])].forEach((listener) => {
      listener(added);
    });
  };
  return { protocol, calls, publish };
}

function fakeLane() {
  const sent = [];
  return {
    sent,
    lane: {
      invoke: async (capability, args, sessionId) => {
        sent.push(['invoke', capability, args, sessionId]);
        return { value: `lane:${capability}`, snapshot: 'held' };
      },
      read: async (requests) => {
        sent.push(['read', requests.map((request) => request.capability)]);
        return requests.map((request) => ({ ok: true, value: `lane:${request.capability}` }));
      },
    },
  };
}

const snapshot = () => 'held';

test("the replaced capabilities are answered from the connection's sections", async () => {
  const { protocol } = fakeProtocol([
    entry('agents', null, [{ id: 'worker' }]),
    entry('providerSetup', null, { providers: [] }),
    entry('providerAccounts', 'openai-oauth', { accounts: [] }),
    entry('config', 'onboarding', { completed: false }),
  ]);
  const { lane, sent } = fakeLane();
  const wrapped = withSectionCapabilities({ lane, protocol, snapshot });
  assert.deepEqual(await wrapped.invoke('listAgents', [], undefined), { value: [{ id: 'worker' }], snapshot: 'held' });
  assert.deepEqual((await wrapped.invoke('getProviderAccounts', ['openai-oauth'], undefined)).value, { accounts: [] });
  assert.deepEqual((await wrapped.invoke('getOnboardingStatus', undefined, undefined)).value, { completed: false });
  assert.deepEqual(sent, [], 'the lane was never asked');
});
