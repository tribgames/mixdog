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

test('allow_all_actions_off_is_an_ordinary_call', async () => {
  const { client, hostCalls, api } = await setup();
  await api.invokeCapability({ capability: 'setDeveloperOption', args: ['allowAllActions', false], sessionId: 's1' });
  assert.deepEqual(hostCalls, []);
  assert.ok(client.calls.length > 0);
});

test('sign_in_capability_is_observed_by_the_host', async () => {
  const { hostCalls, api } = await setup();
  await api.invokeCapability({ capability: 'getMcpOAuthLoginStatus', args: ['flow1'], sessionId: 's1' });
  assert.equal(hostCalls[0][0], 'observeSignIn');
  assert.equal(hostCalls[0][1], 'getMcpOAuthLoginStatus');
  assert.deepEqual(hostCalls[0][2], ['flow1']);
});

test('lead_face_change_is_announced', async () => {
  const { client, api } = await setup();
  await api.invokeCapability({ capability: 'setBotOrder', args: [['a']], sessionId: 's1' });
  await new Promise((r) => setImmediate(r));
  assert.ok(client.calls.some((c) => c.method === 'ui/settings/announce' && c.params.scope === 'desktop'));
});

test('server_window_quota_is_answered_by_the_pc', async () => {
  const { client, api } = await setup({
    role: 'server:c1',
    hostOverrides: { invokePcQuotaCapability: async () => ({ value: { rows: [] } }) },
  });
  const result = await api.invokeCapability({ capability: 'getUsageDashboard', args: [] });
  assert.deepEqual(result, { value: { rows: [] } });
  assert.equal(client.calls.length, 0);
});

test('server_window_other_call_falls_through_to_the_core', async () => {
  const { client, hostCalls, api } = await setup({ role: 'server:c1' });
  await api.invokeCapability({ capability: 'setModel', args: ['openai', 'gpt-x'], sessionId: 's1' });
  assert.deepEqual(hostCalls, [['pcInvoke', 'setModel']]);
  assert.ok(client.calls.length > 0);
});

test('server_window_read_merges_positionally', async () => {
  const { client, api } = await setup({
    role: 'server:c1',
    answer: async () => ({ ok: true, value: 'core' }),
    hostOverrides: {
      readPcQuotaCapabilities: async (requests) =>
        requests.map((r) => (r.capability === 'getUsageDashboard' ? { ok: true, value: 'pc' } : null)),
    },
  });
  const out = await api.readCapabilities([
    { capability: 'getUsageDashboard' },
    { capability: 'contextStatus', sessionId: 's1' },
    { capability: 'getUsageDashboard' },
  ]);
  assert.equal(out.length, 3);
  assert.equal(out[0].value, 'pc');
  assert.equal(out[2].value, 'pc');
  assert.ok(client.calls.length > 0);
});

test('main_window_read_does_not_ask_the_host', async () => {
  const { hostCalls, api } = await setup({
    hostOverrides: { readPcQuotaCapabilities: async () => assert.fail('asked the host') },
  });
  await api.readCapabilities([{ capability: 'contextStatus', sessionId: 's1' }]).catch(() => undefined);
  assert.deepEqual(hostCalls, []);
});

test('failure_is_mapped_as_the_ipc_path_returned_it', async () => {
  const rpc = Object.assign(new Error('x'), {
    detail: {
      kind: 'rpc',
      code: -32602,
      data: { reason: 'invalidParams', path: 'p', expected: 'path must be a string' },
    },
  });
  const { api } = await setup({
    answer: async () => {
      throw rpc;
    },
  });
  await assert.rejects(api.invokeCapability({ capability: 'setModel', args: ['a', 'b'], sessionId: 's1' }), TypeError);
});

test('image_attachment_capabilities_send_no_thread_read', async () => {
  const ref = 'a'.repeat(64);
  const { client, api } = await setup({
    answer: async (method) => {
      if (method === 'thread/start') return { thread: { id: 'control-1' } };
      if (method === 'thread/resizeImage') return { data: 'BBBB', mimeType: 'image/webp', originalRef: ref };
      if (method === 'thread/stageAttachmentOriginal') return { originalRef: ref };
      if (method === 'thread/read') return { thread: { id: 'control-1' }, items: [] };
      return { ok: true };
    },
  });
  const resized = await api.invokeCapability({
    capability: 'resizeImage',
    args: [{ data: 'AAAA', mimeType: 'image/png', filename: 'shot.png' }],
  });
  const staged = await api.invokeCapability({
    capability: 'stageAttachmentOriginal',
    args: [{ data: 'AAAA', mimeType: 'image/png' }],
  });
  assert.equal(resized.value.data, 'BBBB');
  assert.equal(staged.value.originalRef, ref);
  assert.deepEqual(
    client.calls.filter((call) => call.method === 'thread/read'),
    [],
    'resizeImage and stageAttachmentOriginal must not trigger thread/read'
  );
});

// Defect caught: aborting transcribeAudio on desktop direct mode left the server RPC running without sending voice/transcription/cancel,
// or omitted the takeId needed to avoid cancelling another concurrent take on the same window connection.
test('transcribe_audio_abort_rejects_and_notifies_server_cancel_with_take_id', async () => {
  let resolveSeen;
  const seen = new Promise((resolve) => {
    resolveSeen = resolve;
  });
  let finishTranscribe;
  const { client, api } = await setup({
    answer: async (method, params) => {
      if (method === 'thread/start') return { thread: { id: 'control-1' } };
      if (method === 'voice/transcribeAudio') {
        resolveSeen(params);
        return new Promise((resolve) => {
          finishTranscribe = resolve;
        });
      }
      return { ok: true };
    },
  });
  const controller = new AbortController();
  const pending = api.invokeCapability(
    { capability: 'transcribeAudio', args: [{ data: 'YWJj', mimeType: 'audio/webm' }] },
    { signal: controller.signal }
  );
  const sentParams = await seen;
  const takeId = sentParams?.input?.takeId;
  assert.equal(typeof takeId, 'string');
  assert.ok(takeId.length > 0, 'transcribeAudio carries a non-empty takeId');
  controller.abort();
  await assert.rejects(pending, { name: 'AbortError' });
  assert.deepEqual(client.notifies, [{ method: 'voice/transcription/cancel', params: { takeId } }]);
  finishTranscribe?.('');
});

// Defect caught: aborting one of two concurrent direct-mode transcribeAudio calls sent an unscoped cancel.
test('transcribe_audio_concurrent_abort_sends_only_the_aborted_take_id', async () => {
  const seen = new Map();
  const finishers = new Map();
  const { client, api } = await setup({
    answer: async (method, params) => {
      if (method === 'thread/start') return { thread: { id: 'control-1' } };
      if (method === 'voice/transcribeAudio') {
        const takeId = params?.input?.takeId;
        seen.get(takeId)?.();
        return new Promise((resolve) => {
          finishers.set(takeId, resolve);
        });
      }
      return { ok: true };
    },
  });
  const seenA = new Promise((resolve) => seen.set('take-a', resolve));
  const seenB = new Promise((resolve) => seen.set('take-b', resolve));
  const ctrlA = new AbortController();
  const ctrlB = new AbortController();
  const callA = api.invokeCapability(
    {
      capability: 'transcribeAudio',
      args: [{ data: 'YWJj', mimeType: 'audio/webm', takeId: 'take-a' }],
      sessionId: 'sess-a',
    },
    { signal: ctrlA.signal }
  );
  const callB = api.invokeCapability(
    {
      capability: 'transcribeAudio',
      args: [{ data: 'ZGVm', mimeType: 'audio/webm', takeId: 'take-b' }],
      sessionId: 'sess-b',
    },
    { signal: ctrlB.signal }
  );
  await Promise.all([seenA, seenB]);
  ctrlA.abort();
  await assert.rejects(callA, { name: 'AbortError' });
  assert.deepEqual(client.notifies, [{ method: 'voice/transcription/cancel', params: { takeId: 'take-a' } }]);
  finishers.get('take-b')?.('words from b');
  assert.equal((await callB).value, 'words from b');
  finishers.get('take-a')?.('');
});
