import assert from 'node:assert/strict';
import test from 'node:test';

import { DesktopServiceClient } from './desktop-service-client.ts';
const clientWith = (lanes = {}) =>
  new DesktopServiceClient({
    serviceLane: { call: async () => null, dispose() {} },
    capabilityLane: {},
    operationLane: {},
    sessionLane: { dispose() {} },
    ...lanes,
  });

test('a client calls its capability, operation and service lanes and never a transport', async () => {
  const seen = [];
  const client = clientWith({
    serviceLane: {
      call: async (method, args) => {
        seen.push(['service', method, args]);
        return 'svc';
      },
    },
    capabilityLane: {
      invoke: async (capability, args, sessionId) => {
        seen.push(['capability', capability, args, sessionId]);
        return { value: 1, snapshot: null };
      },
      read: async (requests) => {
        seen.push(['read', requests]);
        return [];
      },
    },
    operationLane: {
      invoke: async (method, args) => {
        seen.push(['operation', method, args]);
        return 'op';
      },
    },
  });
  assert.equal(await client.listAgentPool(), 'svc');
  await client.invokeCapability('setModel', ['m'], 's1');
  await client.readCapabilities([{ capability: 'listPresets' }]);
  assert.equal(await client.invokeDesktopOperation('gitStatus', ['/r']), 'op');
  assert.deepEqual(seen, [
    ['service', 'listAgentPool', []],
    ['capability', 'setModel', ['m'], 's1'],
    ['read', [{ capability: 'listPresets' }]],
    ['operation', 'gitStatus', ['/r']],
  ]);
});
