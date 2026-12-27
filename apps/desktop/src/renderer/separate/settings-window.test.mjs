import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { takeComposerText } from '../composer-text-inbox.ts';
import { installTestDom, toolModulesSource } from '../test-support/test-dom.mjs';
import { COMPOSE_EVENT, followSettingsWindow } from './settings-window.ts';

const settings = { kind: 'settings' };

function setup(separate) {
  const { dom } = installTestDom(null, {
    html: '<!doctype html><html><body></body></html>',
    jsdom: { url: 'about:blank' },
    expose: ['Event', 'CustomEvent'],
    actEnvironment: false,
  });
  const calls = [];
  let tell;
  dom.window.mixdogDesktop = {
    separate: separate ?? {
      open: async (...args) => void calls.push(['open', ...args]),
      close: (key) => calls.push(['close', key]),
      on: (listener) => {
        tell = listener;
        return () => {};
      },
    },
  };
  const heard = [];
  const hear = (name) => dom.window.addEventListener(name, (event) => heard.push([name, event.detail]));
  return {
    calls,
    heard,
    hear,
    message: (message) => tell({ type: 'message', key: 'settings', part: settings, message }),
    tell: (event) => tell(event),
  };
}

test('what settings say happens in the main window too, nothing else does, and what shows there ends them', () => {
  const { calls, heard, hear, message } = setup();
  followSettingsWindow();
  for (const name of ['mixdog:voice-runtime-changed', 'mixdog:open-task-session', 'mixdog:setup-changed']) hear(name);
  message({ name: 'mixdog:voice-runtime-changed', detail: { ready: true } });
  message({ name: 'mixdog:setup-changed' });
  assert.deepEqual(calls, []);
  message({ name: 'mixdog:open-task-session', detail: { sessionId: 's' }, raise: true });
  message({ name: COMPOSE_EVENT, detail: 'fix this', raise: true });
  assert.deepEqual(heard, [
    ['mixdog:voice-runtime-changed', { ready: true }],
    ['mixdog:open-task-session', { sessionId: 's' }],
  ]);
  assert.deepEqual(takeComposerText(), ['fix this']);
  assert.deepEqual(calls, [
    ['close', 'settings'],
    ['close', 'settings'],
  ]);
});

test('a request to connect reaches the window of settings, is answered there, and leaves when answered elsewhere', async (t) => {
  const { root, document, window } = installTestDom(t, {
    rootId: 'root',
    expose: [
      'navigator',
      'Event',
      'CustomEvent',
      'KeyboardEvent',
      'HTMLElement',
      'Element',
      'Node',
      'MutationObserver',
    ],
  });
  window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  const waiting = (claimId) => ({ claimId, name: `Phone ${claimId}`, method: 'code', expiresAt: Date.now() + 60_000 });
  const info = {
    enabled: true,
    connected: true,
    relay: { clientUrl: 'https://relay.example/d/a/', token: '', clients: [] },
  };
  const { sections, publishSection } = toolModulesSource();
  let remote;
  const publish = (claims) => {
    remote = { disabled: false, clients: [], settings: { enabled: true, name: 'Desk' }, info, claims };
    publishSection('remote', remote);
  };
  publish([waiting('k1')]);
  const answers = [];
  const answered = Promise.withResolvers();
  window.mixdogDesktop = {
    sections,
    separate: { self: { tell() {} } },
    readCapabilities: async (requests) => requests.map(() => ({ ok: true, value: null })),
    invokeCapability: async () => ({ value: null, snapshot: null }),
    listProviderModels: async () => [],
    getSnapshot: async () => null,
    subscribeState: () => () => {},
    getRemoteAccessInfo: async () => null,
    getRemoteConnectionState: async () => remote,
    listRemoteClientClaims: async () => remote.claims,
    resolveRemoteClientClaim: (...answer) => {
      answers.push(answer);
      return answered.promise;
    },
  };
  const { settingsSurface } = await import('./settings-surface.tsx');
  const handover = { section: 'connection', dialog: 'connect' };
  await act(async () =>
    root.render(React.createElement(settingsSurface.Surface, { part: settings, handover, onClose() {} }))
  );
  const title = () => document.querySelector('.mx-dialog-card h2')?.textContent;
  const device = () => document.querySelector('.conn-device b')?.textContent;
  const button = (name) => [...document.querySelectorAll('.mx-dialog-foot button')].find((b) => b.textContent === name);
  assert.equal(title(), 'Connection request');
  assert.equal(device(), 'Phone k1');
  assert.ok(button('Deny'));

  await act(async () => publish([]));
  assert.equal(title(), 'Connect a device', 'answered in another window');
  await act(async () => publish([waiting('k2')]));
  assert.equal(device(), 'Phone k2', 'one that arrives while the code shows');
  assert.deepEqual(answers, [], 'nothing is answered without a press');

  await act(async () => button('Allow').click());
  // The core publishes the list without the request before it answers the call.
  await act(async () => publish([]));
  assert.equal(device(), 'Phone k2');
  await act(async () => answered.resolve(true));
  assert.equal(title(), 'Connected');
  assert.deepEqual(answers, [['k2', true]]);
});
