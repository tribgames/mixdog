import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

// Issue #418: a conversation driven from a paired phone is shown in no Desktop window, so `setup status connection` waited
// for a window of that conversation to claim it and failed after 15 s. The core tells every Desktop window of such a status
// read (`setup/hostRequest`), and a window answers it whatever conversation it shows.
test('a window that shows another conversation answers a status read the core tells every window', {
  timeout: 10_000,
}, async (t) => {
  const { installTestDom } = await import('./test-support/test-dom.mjs');
  const { root } = installTestDom(t, { rootId: 'root', expose: ['Event', 'MutationObserver'] });
  const { useSetupDesktopRequest } = await import('./use-setup-desktop-request.ts');

  const calls = [];
  let completed;
  const receipt = new Promise((resolve) => {
    completed = resolve;
  });
  const api = {
    getRemoteAccessInfo: async () => ({
      relayBrowserUrl: 'credential-canary',
      clients: [
        { id: 'phone', name: 'Pixel', platform: 'android', browser: '', createdAt: 1, lastSeenAt: 2, online: true },
      ],
    }),
    invokeCapability: async ({ capability, args, sessionId }) => {
      calls.push({ capability, id: args[0], sessionId });
      if (capability === 'claimSetupRequest')
        return { value: { id: args[0], args: { action: 'status', domain: 'connection' } } };
      if (capability === 'completeSetupRequest') completed(args[2]);
      return { value: true };
    },
    subscribeSetupHostRequests: (listener) => {
      queueMicrotask(() => listener('req-phone'));
      return () => {};
    },
  };
  function Window() {
    useSetupDesktopRequest(null, 'sess_on_screen', api);
    return null;
  }
  await act(async () => root.render(React.createElement(Window)));

  const answered = await receipt;
  assert.deepEqual(
    answered.result.clients.map((client) => client.id),
    ['phone']
  );
  assert.equal(answered.result.scope, 'desktop-host');
  assert.doesNotMatch(JSON.stringify(answered), /credential-canary/);
  assert.deepEqual(
    calls.map(({ capability, id }) => [capability, id]),
    [
      ['claimSetupRequest', 'req-phone'],
      ['completeSetupRequest', 'req-phone'],
    ]
  );
});
