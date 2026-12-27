// createCapabilitiesApi over a fake client: the requests equal what main's lane sent for the same call, and the host
// intercepts (allow-all, sign-in, PC quota) fire where the IPC handler had them.
import assert from 'node:assert/strict';
import test from 'node:test';

import { routeCapability } from '../../shared/core-lanes/capability-route.ts';
import { createCapabilitiesApi } from './api-capabilities.ts';
import { createDirectContext } from './context.ts';
import { createRendererConnection } from './renderer-connection.ts';

function fakeClient(answer) {
  const calls = [];
  const notifies = [];
  return {
    calls,
    notifies,
    status: { state: 'ready' },
    store: {
      sections: () => [],
      section: () => undefined,
      appFeed: () => ({ epoch: 'e1' }),
      subscribe: () => () => undefined,
    },
    async call(method, params) {
      calls.push({ method, params });
      return answer(method, params);
    },
    notify: (method, params) => {
      notifies.push({ method, params });
    },
    subscribeApp: async () => undefined,
    respond: () => undefined,
    pendingServerRequests: () => [],
    on: () => () => undefined,
    close: async () => undefined,
  };
}

async function setup({
  role,
  answer = async (method) => (method === 'thread/read' ? { thread: { id: 's1' }, items: [] } : { ok: true }),
  hostOverrides = {},
} = {}) {
  const client = fakeClient(answer);
  const connection = createRendererConnection({ open: async () => client });
  await connection.start();
  // A server window's primary socket is `main` on the server's core; this PC's core names its other socket `server:<id>`.
  const ctx = {
    ...createDirectContext(connection),
    window: () => ({ role: 'main' }),
    pcClient: () => ({ server: { connection: { window: { role: role ?? 'main' } } } }),
  };
  const hostCalls = [];
  const host = {
    enableAllowAllActions: async () => {
      hostCalls.push(['enableAllowAllActions']);
      return { value: 'settings' };
    },
    observeSignIn: (...a) => void hostCalls.push(['observeSignIn', ...a]),
    invokePcQuotaCapability: async (request) => {
      hostCalls.push(['pcInvoke', request.capability]);
      return null;
    },
    readPcQuotaCapabilities: async (requests) => requests.map(() => null),
    ...hostOverrides,
  };
  return { client, hostCalls, api: createCapabilitiesApi(ctx, { host }) };
}

test('invoke_sends_the_route_main_sent', async () => {
  const { client, api } = await setup();
  await api.invokeCapability({ capability: 'setModel', args: ['openai', 'gpt-x'], sessionId: 's1' });
  const expected = routeCapability('setModel', ['openai', 'gpt-x'], 's1');
  assert.deepEqual(client.calls[0], { method: expected.method, params: expected.params });
});

test('allow_all_actions_enable_goes_to_the_host_only', async () => {
  const { client, hostCalls, api } = await setup();
  const result = await api.invokeCapability({ capability: 'setDeveloperOption', args: ['allowAllActions', true] });
  assert.deepEqual(result, { value: 'settings' });
  assert.deepEqual(hostCalls, [['enableAllowAllActions']]);
  assert.equal(client.calls.length, 0, 'nothing is written by the window itself');
});
