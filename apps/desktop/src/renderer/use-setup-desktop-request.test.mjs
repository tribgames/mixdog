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

// Issue #418 review: Desktop keeps the conversations shown before the one on screen mounted (a tab behind the shown one, a
// hidden carousel leaf), and in v1.5.0 a window claimed and applied a change of one from its lane. It still does: the window
// declines only a change the page never gets (core-direct/session-states).
test('a change of a conversation mounted behind the shown one is claimed from its lane, as in v1.5.0', {
  timeout: 10_000,
}, async (t) => {
  const { installTestDom } = await import('./test-support/test-dom.mjs');
  const { root } = installTestDom(t, { rootId: 'root', expose: ['Event', 'MutationObserver'] });
  const { useSetupDesktopRequest } = await import('./use-setup-desktop-request.ts');

  const claims = [];
  const api = {
    getRemoteAccessInfo: async () => ({ relayBrowserUrl: '', clients: [] }),
    invokeCapability: async ({ capability, args, sessionId }) => {
      if (capability === 'claimSetupRequest') claims.push([args[0], sessionId]);
      return { value: null };
    },
  };
  let publish = () => {};
  const lanes = (listener) => {
    publish = listener;
    return () => {};
  };
  const frame = (sessionId, id) => ({ sessionId, snapshot: { setupUiRequest: { id, at: 1 } } });
  // B is shown; A is mounted behind it.
  function Window() {
    useSetupDesktopRequest(null, 'sess_b', api, lanes);
    return null;
  }
  await act(async () => root.render(React.createElement(Window)));
  await act(async () => publish(frame('sess_a', 'req-a')));
  await act(async () => publish(frame('sess_a', 'req-a')));
  assert.deepEqual(claims, [['req-a', 'sess_a']]);
});

// Issue #418 review: the core offers a status read again when the window that claimed it closed before its receipt. A window
// that was told it once (and lost the claim to that window) claims it again instead of leaving it to its claim window.
test('a status read the core offers again is claimed again', { timeout: 10_000 }, async (t) => {
  const { installTestDom } = await import('./test-support/test-dom.mjs');
  const { root } = installTestDom(t, { rootId: 'root', expose: ['Event', 'MutationObserver'] });
  const { useSetupDesktopRequest } = await import('./use-setup-desktop-request.ts');

  const calls = [];
  let completed;
  const receipt = new Promise((resolve) => {
    completed = resolve;
  });
  let offer = () => {};
  let claims = 0;
  const api = {
    getRemoteAccessInfo: async () => ({ relayBrowserUrl: '', clients: [] }),
    invokeCapability: async ({ capability, args }) => {
      calls.push([capability, args[0]]);
      if (capability === 'claimSetupRequest')
        return { value: claims++ === 0 ? null : { id: args[0], args: { action: 'status', domain: 'connection' } } };
      if (capability === 'completeSetupRequest') completed(args[2]);
      return { value: true };
    },
    subscribeSetupHostRequests: (listener) => {
      offer = listener;
      return () => {};
    },
  };
  function Window() {
    useSetupDesktopRequest(null, 'sess_on_screen', api);
    return null;
  }
  await act(async () => root.render(React.createElement(Window)));
  await act(async () => offer('req-1'));
  await act(async () => offer('req-1'));

  assert.deepEqual((await receipt).result.clients, []);
  assert.deepEqual(calls, [
    ['claimSetupRequest', 'req-1'],
    ['claimSetupRequest', 'req-1'],
    ['completeSetupRequest', 'req-1'],
  ]);
});
