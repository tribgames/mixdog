import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { useConnectionsCore } from '../test-support/connections-core-mock.mjs';
import { installTestDom } from '../test-support/test-dom.mjs';
import { updateClaimQueue } from '../remote-claim-store.ts';
import { installSectionStore } from '../section-store.ts';
import { setCachedConnectionInfo } from './connection-info.ts';
import { requestConnectionDialog } from './connection-intent.ts';

const { ConnectionPanel } = await import('./connection-panel.tsx');

const DOM = { rootId: 'root', expose: ['HTMLElement', 'Node', 'KeyboardEvent', 'Event'] };

const readyInfo = (id, clients = []) => ({
  relayBrowserUrl: `https://relay.example/d/${id}/`,
  relayBrowserQrSvg: `<svg data-browser="${id}"></svg>`,
  relayAppQrSvg: `<svg data-device="${id}"></svg>`,
  relayConnectUrl: 'https://relay.example/connect',
  clients,
  enabled: true,
});

const client = (id, name, browser, online, lastSeenAt = 2) => ({
  id,
  name,
  platform: 'Windows',
  browser,
  createdAt: 1,
  lastSeenAt,
  online,
});

const settle = () =>
  act(async () => {
    await new Promise((done) => setTimeout(done, 0));
  });

/** A host API with the remote-access settings, pair code and saved hosts. */
function makeApi({ info = readyInfo('aaaaaaaa'), settings = {}, hosts = [], pairCode, clientAliases = false } = {}) {
  const state = {
    info,
    settings: { enabled: true, name: 'DESKTOP-IBLP835', defaultName: 'DESKTOP-IBLP835', ...settings },
    hosts,
  };
  const calls = [];
  const api = {
    getRemoteAccessInfo: () => Promise.resolve(state.info),
    getRemoteAccessSettings: () => Promise.resolve(state.settings),
    subscribeRemoteAccessSettings: () => () => undefined,
    setRemoteAccessEnabled: (enabled) => {
      calls.push(['enabled', enabled]);
      state.settings = { ...state.settings, enabled };
      state.info = enabled
        ? readyInfo('aaaaaaaa', state.info.clients)
        : { ...state.info, enabled: false, relayBrowserQrSvg: '', relayAppQrSvg: '', relayConnectUrl: '' };
      return Promise.resolve(state.settings);
    },
    setRemotePcName: (name) => {
      calls.push(['name', name]);
      state.settings = { ...state.settings, name: name || state.settings.defaultName };
      return Promise.resolve(state.settings);
    },
    getRemotePairCode:
      pairCode ??
      ((action) => {
        calls.push(['code', action]);
        return Promise.resolve(action === 'release' ? null : { code: '716386', expiresAt: Date.now() + 200_000 });
      }),
    listRemoteHosts: () => Promise.resolve(state.hosts),
    connectRemoteHostByCode: (code) => {
      calls.push(['connect', code]);
      return Promise.resolve({});
    },
    openRemoteHost: (id) => {
      calls.push(['open', id]);
      return Promise.resolve(state.hosts);
    },
    forgetRemoteHost: (id) => {
      calls.push(['forget', id]);
      state.hosts = state.hosts.filter((host) => host.id !== id);
      return Promise.resolve(state.hosts);
    },
    renameRemoteHost: (id, name) => {
      calls.push(['rename-host', id, name]);
      state.hosts = state.hosts.map((host) => (host.id === id ? { ...host, name } : host));
      return Promise.resolve();
    },
    rotateRemoteAccess: () => {
      calls.push(['rotate']);
      state.info = { ...state.info, clients: [] };
      return Promise.resolve(state.info);
    },
    revokeRemoteAccessClient: (id) => {
      calls.push(['revoke', id]);
      state.info = { ...state.info, clients: state.info.clients.filter((row) => row.id !== id) };
      return Promise.resolve(state.info);
    },
    // Device aliases are opt-in so other tests keep Disconnect as each row's only button.
    ...(clientAliases
      ? {
          setRemoteClientAlias: (id, alias) => {
            calls.push(['alias', id, alias]);
            state.info = {
              ...state.info,
              clients: state.info.clients.map((row) => (row.id === id ? { ...row, alias: alias || undefined } : row)),
            };
            return Promise.resolve();
          },
        }
      : {}),
  };
  setCachedConnectionInfo(api, info);
  // biome-ignore lint/correctness/useHookAtTopLevel: useConnectionsCore is a test mock setter, not a React hook
  useConnectionsCore(api);
  return { api, calls, state };
}

async function mount(t, options) {
  const dom = installTestDom(t, DOM);
  const made = makeApi(options);
  t.after(() => updateClaimQueue(() => []));
  await act(async () => dom.root.render(React.createElement(ConnectionPanel, { api: made.api })));
  await settle();
  return { ...dom, ...made };
}

const buttonNamed = (document, name) => [...document.querySelectorAll('button')].find((b) => b.textContent === name);
const click = (element) => act(async () => element.click());
const typeInto = async (input, value) => {
  const set = Object.getOwnPropertyDescriptor(input.constructor.prototype, 'value').set;
  await act(async () => {
    set.call(input, value);
    input.dispatchEvent(new input.ownerDocument.defaultView.Event('input', { bubbles: true }));
  });
};
const pressEscape = (document, window) =>
  act(async () => {
    document.activeElement.dispatchEvent(
      new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })
    );
  });

test('an open Connection panel follows relay descriptors and roster changes, including while switched off', async (t) => {
  const listeners = new Set();
  const snapshot = async () => ({ status: 'ready', entries: [] });
  installSectionStore({
    snapshot,
    subscribe: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  });
  t.after(() => installSectionStore({ snapshot, subscribe: () => () => undefined }));
  const { document, state } = await mount(t, { info: null });
  const phone = client('c1', 'Fold', 'Mixdog App', true);
  let revision = 0;
  const publish = (clients, { connected = true, disabled = false } = {}) =>
    act(async () => {
      const value = {
        clients,
        disabled,
        settings: { ...state.settings, enabled: !disabled },
        info: {
          enabled: !disabled,
          connected,
          relay: { clientUrl: disabled ? '' : 'https://relay.example/d/aaaaaaaa/', token: '', clients },
        },
      };
      const entry = { section: 'remote', key: null, revision: ++revision, value };
      for (const listener of [...listeners])
        listener({ kind: 'sections', changes: [{ section: 'remote', key: null, entry }] });
    });
  const status = () => document.querySelector('.conn-list .conn-status')?.textContent;

  await click(buttonNamed(document, 'Connect a device'));
  assert.ok(document.querySelector('.conn-qr--loading'));
  await publish([phone]);
  assert.ok(document.querySelector('.conn-qr svg'));
  assert.equal(status(), 'Online');
  await publish([{ ...phone, online: false }], { connected: false });
  assert.ok(document.querySelector('.conn-qr--loading'));
  assert.equal(status(), 'Offline');
  await publish([{ ...phone, online: false }], { disabled: true });
  assert.equal(document.querySelector('.mx-dialog-card'), null);
  assert.equal(status(), 'Off');
  assert.equal(buttonNamed(document, 'Disconnect').disabled, false);
  await publish([{ ...phone, pendingRemoval: true }], { disabled: true });
  assert.equal(status(), 'Removing…');
  await publish([], { disabled: true });
  assert.equal(document.querySelector('.conn-empty').textContent, 'No connected devices.');
});

test('a focus refresh supersedes a pending roster read and closing Connection stops new reads', async (t) => {
  const dom = installTestDom(t, DOM);
  const { api } = makeApi();
  const pages = [];
  const subscriptions = new Set();
  api.subscribeHostListsChanged = (listener) => {
    subscriptions.add(listener);
    return () => subscriptions.delete(listener);
  };
  api.getRemoteConnectionState = () => {
    const page = Promise.withResolvers();
    pages.push(page);
    return page.promise;
  };
  const render = (active) => act(async () => dom.root.render(React.createElement(ConnectionPanel, { api, active })));
  const focus = () => act(async () => dom.window.dispatchEvent(new dom.window.Event('focus')));
  await render(true);
  assert.equal(pages.length, 1);
  await focus();
  assert.equal(pages.length, 2, 'the first read has not settled');
  await focus();
  await focus();
  assert.equal(pages.length, 2, 'invalidation cannot accumulate unresolved calls');
  const state = { info: null, settings: null, disabled: false };
  await act(async () => pages[1].resolve({ ...state, clients: [] }));
  assert.equal(pages.length, 3, 'the latest invalidation runs as soon as a slot opens');
  await act(async () => pages[2].resolve({ ...state, clients: [] }));
  await act(async () => pages[0].resolve({ ...state, clients: [client('old', 'Old phone', 'Mixdog App', false)] }));
  assert.equal(dom.document.querySelector('.conn-empty').textContent, 'No connected devices.');

  await render(false);
  await focus();
  assert.equal(pages.length, 3);
  assert.equal(subscriptions.size, 0);
});

test('a paged roster stays manageable offline and a late page cannot restore removed devices', async (t) => {
  const listeners = new Set();
  const pair = client('c1', 'Fold', 'Mixdog App', true);
  const settings = { enabled: true, name: 'Desk', defaultName: 'Desk' };
  const ready = {
    clients: [pair],
    disabled: false,
    settings,
    info: {
      enabled: true,
      connected: true,
      relay: { clientUrl: 'https://relay.example/d/aaaaaaaa/', clients: [pair] },
    },
  };
  const snapshot = async () => ({
    status: 'ready',
    entries: [{ section: 'remote', key: null, revision: 1, value: ready }],
  });
  installSectionStore({
    snapshot,
    subscribe: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  });
  t.after(() =>
    installSectionStore({ snapshot: async () => ({ status: 'ready', entries: [] }), subscribe: () => () => undefined })
  );
  const dom = installTestDom(t, DOM);
  const { api, calls } = makeApi({ info: readyInfo('aaaaaaaa', [pair]) });
  const pages = [];
  api.getRemoteConnectionState = () => {
    const page = Promise.withResolvers();
    pages.push(page);
    return page.promise;
  };
  await act(async () => dom.root.render(React.createElement(ConnectionPanel, { api })));
  const { document } = dom;
  await click(buttonNamed(document, 'Connect a device'));
  assert.ok(document.querySelector('.conn-qr svg'));
  assert.equal(pages.length, 0, 'an inline roster does not leave a page blocking the next stub');
  let revision = 1;
  const publish = (value) =>
    act(async () => {
      const entry = { section: 'remote', key: null, revision: ++revision, value };
      for (const listener of [...listeners])
        listener({ kind: 'sections', changes: [{ section: 'remote', key: null, entry }] });
    });
  const offline = { ...ready, clients: [{ ...pair, online: false }], info: { ...ready.info, connected: false } };
  await publish(null);
  await act(async () => pages[0].resolve(offline));
  assert.ok(document.querySelector('.conn-qr--loading'));
  assert.equal(document.querySelector('.conn-list .conn-status').textContent, 'Offline');
  await click(buttonNamed(document, 'Close'));
  await click(buttonNamed(document, 'Disconnect'));
  await click(buttonNamed(document, 'Confirm disconnect'));
  assert.deepEqual(
    calls.filter(([op]) => op === 'revoke'),
    [['revoke', pair.id]]
  );

  const beforeStub = pages.length;
  await publish(null);
  assert.equal(pages.length, beforeStub + 1, 'a later stub issues its own read');
  await publish({ ...offline, clients: [] });
  await act(async () => {
    for (const page of pages.slice(1)) page.resolve(offline);
  });
  assert.equal(document.querySelector('.conn-empty').textContent, 'No connected devices.');
});

test('the switch turns remote access off: the Connect button disables and the list dims with "Off" rows', async (t) => {
  const info = readyInfo('cccccccc', [client('c1', 'Fold · Mixdog App', 'Mixdog App', true)]);
  const { document, calls } = await mount(t, { info });
  const toggle = document.querySelector('input[aria-label="Use this PC from other devices"]');
  await click(toggle);
  await settle();
  assert.deepEqual(calls, [['enabled', false]]);
  assert.equal(toggle.checked, false);
  assert.equal(
    document.querySelector('.conn-card .conn-row:nth-child(2) .conn-row-meta').textContent,
    'Off. Connected devices can’t use this PC for now.'
  );
  assert.equal(buttonNamed(document, 'Connect a device').disabled, true);
  assert.equal(
    buttonNamed(document, 'Open another PC').disabled,
    false,
    'opening another PC does not depend on the switch'
  );
  assert.ok(document.querySelector('.conn-group.is-dimmed'));
  assert.equal(document.querySelector('.conn-group .conn-status').textContent, 'Off');
  assert.equal(document.querySelectorAll('.conn-list .conn-row').length, 1, 'the device list is kept');
});

test('Disconnect all (two or more devices) confirms with the count; a single device has no such link; per-row disconnect needs two clicks', async (t) => {
  const info = readyInfo('dddddddd', [
    client('c1', 'Fold · Mixdog App', 'Mixdog App', true),
    client('c2', 'Laptop · Chrome', 'Chrome', false),
  ]);
  const { document, calls } = await mount(t, { info });
  await click(buttonNamed(document, 'Disconnect all'));
  const dialog = document.querySelector('.mx-dialog-card');
  assert.equal(dialog.querySelector('h2').textContent, 'Disconnect all devices');
  assert.match(dialog.querySelector('.mx-dialog-text').textContent, /2 devices/);
  assert.deepEqual(
    [...dialog.querySelectorAll('footer button')].map((b) => b.textContent),
    ['Cancel', 'Disconnect 2']
  );
  await click(buttonNamed(document, 'Cancel'));
  assert.equal(document.querySelector('.mx-dialog-card'), null);
  assert.deepEqual(calls, []);

  const rowButton = () => document.querySelector('.conn-list .conn-row button');
  await click(rowButton());
  assert.equal(rowButton().textContent, 'Confirm disconnect');
  assert.deepEqual(calls, []);
  await click(rowButton());
  await settle();
  assert.deepEqual(calls, [['revoke', 'c1']]);
  assert.equal(buttonNamed(document, 'Disconnect all'), undefined, 'one device left: no disconnect-all');

  await click(document.querySelector('.conn-list .conn-row button'));
  await click(document.querySelector('.conn-list .conn-row button'));
  await settle();
  assert.equal(document.querySelectorAll('.conn-list .conn-row').length, 0);
});

test('Disconnect all runs rotateRemoteAccess after the "Disconnect N" confirmation', async (t) => {
  const info = readyInfo('dedededede', [
    client('c1', 'Fold · Mixdog App', 'Mixdog App', true),
    client('c2', 'Laptop · Chrome', 'Chrome', false),
  ]);
  const { document, calls } = await mount(t, { info });
  await click(buttonNamed(document, 'Disconnect all'));
  await click(buttonNamed(document, 'Disconnect 2'));
  await settle();
  assert.deepEqual(calls, [['rotate']]);
  assert.equal(document.querySelector('.mx-dialog-card'), null);
});

test('Connect a device: the phone view shows the install QR, the code and the approval step in one view; the code is released when it closes', async (t) => {
  const { document, calls } = await mount(t);
  await click(buttonNamed(document, 'Connect a device'));
  const dialog = document.querySelector('.mx-dialog-card');
  assert.equal(dialog.querySelector('h2').textContent, 'Connect a device');
  assert.deepEqual(
    [...dialog.querySelectorAll('[role="radio"]')].map((tab) => [tab.textContent, tab.getAttribute('aria-checked')]),
    [
      ['Phone', 'true'],
      ['Browser', 'false'],
      ['Other PC', 'false'],
    ]
  );
  await settle();
  assert.ok(dialog.querySelector('.conn-qr svg[data-device="aaaaaaaa"]'));
  assert.deepEqual(
    [...dialog.querySelectorAll('.conn-steps li')].map((li) => [li.dataset.n, li.textContent]),
    [
      ['1', 'Scan with your phone camera to install the Mixdog app'],
      ['2', 'In the app, tap Connect with a code and enter this code'],
      ['3', 'Allow the request on this PC'],
    ]
  );
  assert.equal(dialog.querySelector('.conn-code-tile b').textContent, '716·386');
  assert.match(dialog.querySelector('.conn-code-meta span').textContent, /left/);
  assert.deepEqual(
    calls.map((call) => call[1]),
    ['ensure']
  );
  assert.deepEqual(
    [...dialog.querySelectorAll('footer button')].map((b) => b.textContent),
    ['Close']
  );

  await click(buttonNamed(document, 'Close'));
  assert.equal(calls.at(-1)[1], 'release');
});

test('an open view takes its hold once and asks nothing more until it closes', async (t) => {
  const asks = [];
  const { document, window } = await mount(t, {
    pairCode: (action) => {
      asks.push(action);
      return Promise.resolve(null);
    },
  });
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  t.mock.method(window, 'setTimeout', (...args) => globalThis.setTimeout(...args));
  t.mock.method(window, 'clearTimeout', (id) => globalThis.clearTimeout(id));
  t.mock.method(window, 'setInterval', (...args) => globalThis.setInterval(...args));
  t.mock.method(window, 'clearInterval', (id) => globalThis.clearInterval(id));
  await click(buttonNamed(document, 'Connect a device'));
  await act(async () => void t.mock.timers.tick(2_300));
  assert.deepEqual(asks, ['ensure'], 'no heartbeat: the hold is taken once, whether or not a code has landed');
  await click(buttonNamed(document, 'Close'));
  assert.deepEqual(asks, ['ensure', 'release']);
  await act(async () => void t.mock.timers.tick(2_300));
  assert.deepEqual(asks, ['ensure', 'release'], 'a closed view asks no more');
});

const claim = (extra) => ({
  claimId: 'k1',
  clientId: 'k1',
  name: 'Galaxy Z Fold7',
  platform: 'Android',
  browser: 'Mixdog App',
  desktop: false,
  method: 'code',
  requestedAt: Date.now(),
  expiresAt: Date.now() + 60_000,
  ...extra,
});

test('a request arriving while the Connect dialog is open turns it into the approval; Allow shows Connected, Deny returns to connecting', async (t) => {
  const { document, window, calls } = await mount(t);
  const answers = [];
  window.mixdogDesktop = {
    resolveRemoteClientClaim: (id, approved) => {
      answers.push([id, approved]);
      return Promise.resolve(true);
    },
  };
  await click(buttonNamed(document, 'Connect a device'));
  await settle();
  await act(async () => updateClaimQueue(() => [claim()]));

  assert.equal(document.querySelectorAll('.mx-dialog-card').length, 1, 'the same dialog, no second window');
  const dialog = () => document.querySelector('.mx-dialog-card');
  assert.equal(dialog().querySelector('h2').textContent, 'Connection request');
  assert.equal(dialog().querySelector('.conn-device b').textContent, 'Galaxy Z Fold7');
  assert.deepEqual(
    [...dialog().querySelectorAll('.conn-kv dd')].slice(0, 2).map((dd) => dd.textContent),
    ['Mixdog app · Android', 'Code']
  );
  assert.ok(dialog().querySelector('.conn-note').textContent.includes('files, terminals and agents'));
  assert.deepEqual(
    [...dialog().querySelectorAll('footer button')].map((b) => b.textContent),
    ['Deny', 'Allow']
  );
  assert.equal(calls.at(-1)[1], 'release', 'the code is withdrawn while the approval shows');

  await click(buttonNamed(document, 'Allow'));
  await settle();
  assert.deepEqual(answers, [['k1', true]]);
  assert.equal(dialog().querySelector('h2').textContent, 'Connected');
  assert.equal(dialog().querySelector('b').textContent, 'Galaxy Z Fold7');
  assert.deepEqual(
    [...dialog().querySelectorAll('footer button')].map((b) => b.textContent),
    ['Connect another device', 'Done']
  );
  await click(buttonNamed(document, 'Connect another device'));
  assert.equal(dialog().querySelector('h2').textContent, 'Connect a device');

  await act(async () => updateClaimQueue(() => [claim({ claimId: 'k2', clientId: 'k2', method: 'retry' })]));
  assert.equal(dialog().querySelector('.conn-kv dd:nth-of-type(2)').textContent, 'Retry request');
  await click(buttonNamed(document, 'Deny'));
  await settle();
  assert.deepEqual(answers.at(-1), ['k2', false]);
  assert.equal(dialog().querySelector('h2').textContent, 'Connect a device', 'denied: back to the connect view');
});

test('Escape denies a visible approval; Tab stays inside the dialog', async (t) => {
  const { document, window } = await mount(t);
  const answers = [];
  window.mixdogDesktop = {
    resolveRemoteClientClaim: (id, approved) => {
      answers.push([id, approved]);
      return Promise.resolve(true);
    },
  };
  await act(async () => updateClaimQueue(() => [claim()]));
  await click(buttonNamed(document, 'Connect a device'));
  const dialog = document.querySelector('.mx-dialog-card');
  assert.equal(dialog.querySelector('h2').textContent, 'Connection request', 'a waiting request is shown on open');
  buttonNamed(document, 'Allow').focus();
  await act(async () => {
    document.activeElement.dispatchEvent(
      new window.KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true })
    );
  });
  assert.equal(document.activeElement, buttonNamed(document, 'Deny'), 'Tab wraps to the first button');
  await pressEscape(document, window);
  await settle();
  assert.deepEqual(answers, [['k1', false]]);
});

test('a request that lands while the dialog is closed leaves the dialog alone; View opens it in the approval state', async (t) => {
  const { document, window } = await mount(t);
  window.mixdogDesktop = { resolveRemoteClientClaim: () => Promise.resolve(true) };
  await act(async () => updateClaimQueue(() => [claim()]));
  assert.equal(document.querySelector('.mx-dialog-card'), null);
  await act(async () => requestConnectionDialog('connect'));
  assert.equal(document.querySelector('.mx-dialog-card h2').textContent, 'Connection request');
});

test('a dialog request is ignored while the switch is off', async (t) => {
  const { document } = await mount(t, {
    settings: { enabled: false },
    info: { ...readyInfo('ffffffff'), enabled: false, relayBrowserQrSvg: '', relayAppQrSvg: '' },
  });
  await act(async () => requestConnectionDialog('connect'));
  assert.equal(document.querySelector('.mx-dialog-card'), null);
  await act(async () => requestConnectionDialog('open-pc'));
  assert.ok(document.querySelector('.mx-dialog-card'), 'opening another PC works with the switch off');
});

test('Open another PC: six boxes, auto-start on the sixth digit, waiting text, success closes', async (t) => {
  const connect = Promise.withResolvers();
  const { document, calls, api } = await mount(t);
  api.connectRemoteHostByCode = (code) => {
    calls.push(['connect', code]);
    return connect.promise;
  };
  await click(buttonNamed(document, 'Open another PC'));
  const dialog = document.querySelector('.mx-dialog-card');
  assert.equal(dialog.querySelector('h2').textContent, 'Open another PC');
  assert.equal(dialog.querySelectorAll('.conn-otp > span').length, 6);
  const input = dialog.querySelector('input[name="code"]');
  assert.ok(input);
  assert.equal(buttonNamed(document, 'Connect').disabled, true);
  await typeInto(input, '48291');
  assert.deepEqual(calls, []);
  assert.equal(dialog.querySelectorAll('.conn-otp > span')[5].className, 'is-focus');
  await typeInto(input, '482·917');
  assert.deepEqual(calls, [['connect', '482917']], 'the sixth digit starts the connection');
  assert.deepEqual(
    [...dialog.querySelectorAll('.conn-otp > span')].map((box) => box.textContent),
    ['4', '8', '2', '9', '1', '7']
  );
  assert.equal(dialog.querySelector('.conn-field-msg--busy').textContent, 'Press Allow on that PC to open it');
  assert.ok(dialog.querySelector('.conn-spinner'));
  assert.equal(buttonNamed(document, 'Connecting…').disabled, true);
  assert.equal(buttonNamed(document, 'Cancel').disabled, true, 'the attempt cannot be called back');
  await click(dialog.querySelector('.mx-dialog-close'));
  assert.ok(document.querySelector('.mx-dialog-card'), 'so its end is waited for');
  await act(async () => connect.resolve({}));
  await settle();
  assert.equal(document.querySelector('.mx-dialog-card'), null, 'success closes the dialog');
});

test('saved PCs: Open focuses via openRemoteHost, Forget confirms in a dialog, Rename edits the local alias', async (t) => {
  const { document, calls } = await mount(t, {
    hosts: [{ id: 'h1', name: 'Home PC', url: '', addedAt: 1, lastConnectedAt: 0, open: true }],
  });
  const row = () => document.querySelectorAll('.conn-group')[1].querySelector('.conn-row');
  assert.equal(row().querySelector('.conn-status').textContent, 'Online', 'an open window implies online');
  const rowButton = (name) => [...row().querySelectorAll('button')].find((b) => b.textContent === name);
  await click(rowButton('Open'));
  await settle();
  assert.deepEqual(calls, [['open', 'h1']]);

  await click(rowButton('Rename'));
  let dialog = document.querySelector('.mx-dialog-card');
  assert.equal(dialog.querySelector('input').value, 'Home PC');
  await typeInto(dialog.querySelector('input'), 'Office');
  await click(buttonNamed(document, 'Save'));
  await settle();
  assert.deepEqual(calls.at(-1), ['rename-host', 'h1', 'Office']);
  assert.equal(row().querySelector('b').textContent, 'Office');

  await click(rowButton('Forget'));
  dialog = document.querySelector('.mx-dialog-card');
  assert.equal(dialog.querySelector('h2').textContent, 'Forget Office');
  assert.deepEqual(
    [...dialog.querySelectorAll('footer button')].map((b) => b.textContent),
    ['Cancel', 'Forget']
  );
  assert.equal(
    calls.some((call) => call[0] === 'forget'),
    false
  );
  await click(dialog.querySelector('.mx-button.is-danger'));
  await settle();
  assert.deepEqual(calls.at(-1), ['forget', 'h1']);
  assert.equal(document.querySelectorAll('.conn-group').length, 1, 'no saved PCs left: the group is gone');
});

test('a device whose revoke is pending shows "Removing…" and cannot be revoked again', async (t) => {
  const info = readyInfo('eeeeeeee', [
    { ...client('c1', 'Fold · Mixdog App', 'Mixdog App', true), pendingRemoval: true },
    client('c2', 'Laptop · Chrome', 'Chrome', false),
  ]);
  const { document, calls } = await mount(t, { info });
  const [pending, normal] = [...document.querySelectorAll('.conn-list .conn-row')];
  const action = pending.querySelector('button');
  assert.equal(action.textContent, 'Removing…');
  assert.equal(action.disabled, true);
  assert.ok(pending.textContent.includes('Removing…'));
  assert.equal(normal.querySelector('button').textContent, 'Disconnect');
  assert.equal(normal.querySelector('button').disabled, false);
  await click(action);
  assert.deepEqual(calls, []);
});
