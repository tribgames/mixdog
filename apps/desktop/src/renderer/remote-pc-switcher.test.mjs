import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { installTestDom } from './test-support/test-dom.mjs';
import { useConnectionsCore } from './test-support/connections-core-mock.mjs';

const { RemotePcSwitcher } = await import('./RemotePcSwitcher.tsx');

function installBridge(window, hosts, calls) {
  // biome-ignore lint/correctness/useHookAtTopLevel: useConnectionsCore is a test mock setter, not a React hook
  useConnectionsCore({});
  window.mixdogRemoteWindow = { hostId: 'a', hostName: 'Home PC' };
  window.mixdogRemoteWindowSwitcher = {
    listHosts: () => Promise.resolve(hosts),
    openHost: (id) => {
      calls.push(['open', id]);
      return Promise.resolve(true);
    },
    manageConnections: () => {
      calls.push(['manage']);
      return Promise.resolve(true);
    },
  };
}

test('with several PCs the menu lists them with state, switches, and offers code connect + manage', async (t) => {
  const { root, document, window } = installTestDom(t, { rootId: 'root' });
  const calls = [];
  installBridge(
    window,
    [
      { id: 'a', name: 'Home PC', online: true, lastConnectedAt: 1, current: true },
      { id: 'b', name: 'Studio PC', online: false, lastConnectedAt: 2, current: false },
    ],
    calls
  );
  await act(async () => root.render(React.createElement(RemotePcSwitcher)));
  await act(async () => document.querySelector('button.remote-pc-button').click());
  const items = [...document.querySelectorAll('[role="menuitem"]')];
  assert.equal(items.length, 5);
  assert.match(items[0].textContent, /Home PC.*In use/);
  assert.match(items[1].textContent, /Studio PC.*Offline/);
  assert.equal(items[0].disabled, true);
  assert.match(items[2].textContent, /Open another PC/);
  assert.match(items[4].textContent, /Connection settings/);
  await act(async () => items[1].click());
  assert.deepEqual(calls, [['open', 'b']]);
  await act(async () => document.querySelector('button.remote-pc-button').click());
  await act(async () => [...document.querySelectorAll('[role="menuitem"]')][2].click());
  assert.deepEqual(calls.at(-1), ['manage']);
});

// The main window is Electron without a remote-window marker (a plain browser is a remote surface).
const ELECTRON = { navigator: { userAgent: 'Mozilla/5.0 Electron/30 Mixdog' } };

function installMainWindow(
  window,
  { hosts = [], settings = { enabled: true, name: 'Studio PC', defaultName: 'DESKTOP-IBLP835' } } = {},
  calls = []
) {
  window.mixdogDesktop = {
    listRemoteHosts: () => Promise.resolve(hosts),
    getRemoteAccessSettings: () => Promise.resolve(settings),
    subscribeRemoteAccessSettings: () => () => undefined,
    sshListHosts: () => Promise.resolve([]),
    openRemoteHost: (id) => {
      calls.push(['open', id]);
      return Promise.resolve(hosts);
    },
  };
  // biome-ignore lint/correctness/useHookAtTopLevel: useConnectionsCore is a test mock setter, not a React hook
  useConnectionsCore(window.mixdogDesktop);
}

const settleChip = () =>
  act(async () => {
    await new Promise((done) => setTimeout(done, 0));
  });

test('main window: SSH servers join the PC menu with an "SSH · " detail; an open one is focused, a closed one opens the connect dialog; "Connect SSH server" is an action', async (t) => {
  const { takeConnectionDialogRequest, takeSshHostRequest } = await import('./settings/connection-intent.ts');
  const { root, document, window } = installTestDom(t, { rootId: 'root', expose: ['Event'], globals: ELECTRON });
  installMainWindow(window);
  const calls = [];
  const ssh = [
    { id: 's1', name: 'My VPS', target: 'root@vps.example.com', lastConnectedAt: Date.now() - 1000, open: true },
    { id: 's2', name: 'gpu-box', target: 'gpu-box', lastConnectedAt: Date.now() - 5000, open: false },
  ];
  window.mixdogDesktop.sshListHosts = () => Promise.resolve(ssh);
  window.mixdogDesktop.sshOpenHost = (id) => {
    calls.push(['ssh-open', id]);
    return Promise.resolve({ ok: true, host: ssh[0] });
  };
  await act(async () => root.render(React.createElement(RemotePcSwitcher)));
  await settleChip();
  const openMenu = () => act(async () => document.querySelector('button.remote-pc-button').click());
  const items = () => [...document.querySelectorAll('[role="menuitem"]')];
  await openMenu();
  assert.match(items()[1].textContent, /My VPS.*SSH · Online · Window open/);
  assert.match(items()[2].textContent, /gpu-box.*SSH · /);
  assert.deepEqual(
    items()
      .slice(3)
      .map((item) => item.textContent),
    ['Open another PC', 'Connect SSH server', 'Connect a device', 'Connection settings']
  );

  await act(async () => items()[1].click());
  assert.deepEqual(calls, [['ssh-open', 's1']]);
  assert.equal(takeConnectionDialogRequest(), null, 'an open window is focused without leaving the page');

  await openMenu();
  await act(async () => items()[2].click());
  assert.equal(takeConnectionDialogRequest(), 'ssh-host');
  assert.deepEqual(
    takeSshHostRequest(),
    { id: 's2', name: 'gpu-box', target: 'gpu-box' },
    'a closed one connects through the dialog'
  );

  await openMenu();
  await act(async () =>
    items()
      .find((item) => item.textContent === 'Connect SSH server')
      .click()
  );
  assert.equal(takeConnectionDialogRequest(), 'ssh');
});
