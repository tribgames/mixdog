import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { useConnectionsCore } from '../test-support/connections-core-mock.mjs';
import { installTestDom } from '../test-support/test-dom.mjs';
import { updateClaimQueue } from '../remote-claim-store.ts';
import { installSectionStore } from '../section-store.ts';
import { getCachedConnectionInfo, setCachedConnectionInfo } from './connection-info.ts';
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

test('a displayed device list and its cache survive until the relay answers again', async (t) => {
  const dom = installTestDom(t, DOM);
  const old = readyInfo('aaaaaaaa', [client('c1', 'Fold', 'Mixdog App', true)]);
  const disconnected = Promise.withResolvers();
  const api = { getRemoteAccessInfo: () => disconnected.promise };
  setCachedConnectionInfo(api, old);
  await act(async () => dom.root.render(React.createElement(ConnectionPanel, { api })));
  assert.equal(dom.document.querySelectorAll('.conn-list .conn-row').length, 1);
  await act(async () => disconnected.resolve(null));
  assert.equal(getCachedConnectionInfo(api), null);
  assert.equal(dom.document.querySelector('.conn-list'), null, 'no stale list once the relay lost the link');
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

test('the latest roster can land after both slow-read deadlines and resume readback', async (t) => {
  const dom = installTestDom(t, DOM);
  const { api } = makeApi();
  const pages = [];
  api.getRemoteConnectionState = () => {
    const page = Promise.withResolvers();
    pages.push(page);
    return page.promise;
  };

  let now = 0;
  let nextTimer = 0;
  const timers = new Map();
  t.mock.method(dom.window, 'setTimeout', (callback, delay = 0, ...args) => {
    const id = ++nextTimer;
    timers.set(id, { at: now + delay, run: () => callback(...args) });
    return id;
  });
  t.mock.method(dom.window, 'clearTimeout', (id) => timers.delete(id));
  const elapse = (ms) =>
    act(async () => {
      now += ms;
      for (const [id, timer] of [...timers]) {
        if (timer.at <= now && timers.delete(id)) timer.run();
      }
    });

  await act(async () => dom.root.render(React.createElement(ConnectionPanel, { api })));
  assert.equal(pages.length, 1);
  await elapse(10_000);
  await elapse(10_000);
  assert.equal(pages.length, 2, 'a stalled replacement cannot start an unbounded chain');

  const state = { info: null, settings: null, disabled: false };
  await act(async () => pages[0].resolve({ ...state, clients: [client('old', 'Old phone', 'Mixdog App', false)] }));
  assert.doesNotMatch(dom.document.body.textContent, /Old phone/);
  await act(async () => pages[1].resolve({ ...state, clients: [client('new', 'New phone', 'Mixdog App', false)] }));
  assert.match(dom.document.body.textContent, /New phone/);

  await elapse(10_000);
  assert.equal(pages.length, 3, 'readback resumes without another announcement or focus event');
  await act(async () => pages[2].resolve({ ...state, clients: [] }));
  assert.doesNotMatch(dom.document.body.textContent, /New phone/);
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

async function remoteNoteGroup(t, native) {
  const dom = installTestDom(t, DOM);
  if (native) dom.window.mixdogNative = native;
  await act(async () => dom.root.render(React.createElement(ConnectionPanel, { api: {} })));
  return dom.document.querySelector('.settings-connection-note')?.closest('.settings-group')?.textContent;
}

test('a remote browser titles its connection note "Web app"', async (t) => {
  assert.match(await remoteNoteGroup(t, null), /Web app/);
});

test('the Android app titles its connection note "App", not "Web app"', async (t) => {
  const group = await remoteNoteGroup(t, { platform: 'android', version: '1', call: () => Promise.resolve(true) });
  assert.match(group, /^App/);
  assert.doesNotMatch(group, /Web app/);
});

test('the page has no tabs or lede: identity card, two buttons, one device list, saved PCs', async (t) => {
  const info = readyInfo('bbbbbbbb', [
    client('c1', 'Fold · Mixdog App', 'Mixdog App', true),
    client('c2', 'Laptop · Chrome', 'Chrome', false),
    client('c3', 'Office', 'Mixdog Desktop', false, 0),
  ]);
  const { document } = await mount(t, {
    info,
    hosts: [{ id: 'h1', name: 'Home PC', url: '', addedAt: 1, lastConnectedAt: 0, open: false, online: true }],
  });
  assert.equal(document.querySelector('[role="tab"]'), null);
  assert.ok(!document.body.textContent.includes('Use this PC from your phone, browser, or another PC.'));

  const [identity, access] = document.querySelectorAll('.conn-card .conn-row');
  assert.equal(identity.querySelector('b').textContent, 'DESKTOP-IBLP835');
  assert.equal(identity.querySelector('.conn-row-meta').textContent, 'This PC · Default name (computer name)');
  assert.equal(identity.querySelector('button').textContent, 'Rename');
  assert.equal(access.querySelector('.conn-row-title').textContent, 'Use this PC from other devices');
  assert.equal(access.querySelector('.conn-row-meta').textContent, 'Phones, browsers and other PCs can connect.');
  assert.equal(access.querySelector('input[type="checkbox"]').checked, true);

  assert.deepEqual(
    [...document.querySelectorAll('.conn-toolbar button')].map((b) => b.textContent),
    ['Open another PC', 'Connect a device']
  );
  const heads = [...document.querySelectorAll('.conn-group-head')];
  assert.deepEqual(
    heads.map((head) => head.querySelector('h4').textContent),
    ['Devices connected to this PC3', 'PCs I opened1']
  );
  assert.equal(heads[0].querySelector('button').textContent, 'Disconnect all');

  const rows = [...document.querySelectorAll('.conn-group')[0].querySelectorAll('.conn-row')];
  assert.deepEqual(
    rows.map((row) => [row.querySelector('b').textContent, row.querySelector('.conn-status').textContent]),
    [
      ['Fold', 'Online'],
      ['Laptop', 'Offline'],
      ['Office', 'Offline'],
    ]
  );
  assert.deepEqual(
    rows.map((row) => row.querySelector('.conn-row-meta').textContent.split(' · ')[0]),
    ['Mixdog app', 'Chrome', 'Mixdog PC'],
    'one list for every kind, each with its own kind label'
  );
  assert.equal(
    rows.every((row) => row.querySelector('.conn-tile svg')),
    true
  );
  assert.deepEqual(
    [...document.querySelectorAll('.conn-group')[1].querySelectorAll('button')].map((b) => b.textContent),
    ['Open', 'Rename', 'Forget']
  );
});

test('a renamed PC shows the Windows name in its meta line; Rename opens the name dialog with its helper', async (t) => {
  const { document, calls } = await mount(t, { settings: { name: 'Studio PC' } });
  assert.equal(
    document.querySelector('.conn-card .conn-row-meta').textContent,
    'This PC · Computer name DESKTOP-IBLP835'
  );
  await click(buttonNamed(document, 'Rename'));
  const dialog = document.querySelector('.mx-dialog-card');
  assert.equal(dialog.querySelector('h2').textContent, 'This PC’s name');
  assert.equal(dialog.querySelector('input').value, 'Studio PC');
  assert.equal(
    dialog.querySelector('.mx-dialog-text').textContent,
    'Leave empty to go back to the default name (DESKTOP-IBLP835).'
  );
  assert.deepEqual(
    [...dialog.querySelectorAll('footer button')].map((b) => b.textContent),
    ['Cancel', 'Save']
  );
  const close = dialog.querySelector('.mx-dialog-close');
  assert.equal(close?.getAttribute('aria-label'), 'Close', 'the header carries the shared close button');
  assert.equal(document.activeElement, dialog.querySelector('input'), 'focus still opens on the name field');
  await typeInto(dialog.querySelector('input'), '');
  await click(buttonNamed(document, 'Save'));
  await settle();
  assert.deepEqual(calls, [['name', '']], 'an empty name resets to the default');
  assert.equal(document.querySelector('.mx-dialog-card'), null);
  assert.equal(document.querySelector('.conn-card .conn-row b').textContent, 'DESKTOP-IBLP835');
});

test('a connected device can be given a local alias; the default label stays as secondary text and clearing restores it', async (t) => {
  const info = readyInfo('eeeeeeee', [
    client('c1', 'iPhone · Safari', 'Safari', true),
    client('c2', 'iPhone · Safari', 'Safari', false),
  ]);
  const { document, calls } = await mount(t, { info, clientAliases: true });
  const rows = () => [...document.querySelectorAll('.conn-list .conn-row')];
  const renameButton = (row) => [...row.querySelectorAll('button')].find((b) => b.textContent === 'Rename');
  assert.equal(rows().filter((row) => renameButton(row)).length, 2, 'every device has a Rename action');

  await click(renameButton(rows()[0]));
  const dialog = document.querySelector('.mx-dialog-card');
  assert.equal(dialog.querySelector('h2').textContent, 'Rename device');
  await typeInto(dialog.querySelector('input'), 'Mom’s iPhone');
  await click(buttonNamed(document, 'Save'));
  await settle();
  assert.deepEqual(calls, [['alias', 'c1', 'Mom’s iPhone']]);
  assert.equal(rows()[0].querySelector('b').textContent, 'Mom’s iPhone');
  assert.ok(rows()[0].querySelector('.conn-row-meta').textContent.startsWith('iPhone · '), 'default label kept');
  assert.equal(rows()[1].querySelector('b').textContent, 'iPhone');

  await click(renameButton(rows()[0]));
  await typeInto(document.querySelector('.mx-dialog-card input'), '');
  await click(buttonNamed(document, 'Save'));
  await settle();
  assert.deepEqual(calls.at(-1), ['alias', 'c1', '']);
  assert.equal(rows()[0].querySelector('b').textContent, 'iPhone');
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

test('Connect a device: browser view has the full-width address with copy plus the code; the other-PC view has only the code', async (t) => {
  const { document, calls } = await mount(t);
  await click(buttonNamed(document, 'Connect a device'));
  const tab = (name) => [...document.querySelectorAll('[role="radio"]')].find((el) => el.textContent === name);
  await click(tab('Browser'));
  await settle();
  const dialog = document.querySelector('.mx-dialog-card');
  assert.equal(dialog.querySelector('.conn-address code').textContent, 'relay.example/connect');
  assert.ok(dialog.querySelector('.conn-address button[aria-label="Copy"]'));
  assert.equal(dialog.querySelector('.conn-code-tile b').textContent, '716·386');
  assert.deepEqual(
    [...dialog.querySelectorAll('.conn-steps li')].map((li) => [li.dataset.n, li.textContent]),
    [
      ['1', 'Open this address in a browser'],
      ['2', 'Enter this code'],
    ]
  );
  assert.equal(dialog.querySelector('footer .conn-footnote').textContent, 'Notifications only work in the app.');
  assert.equal(dialog.querySelector('footer .conn-link'), null);

  await click(tab('Other PC'));
  assert.equal(calls.filter((call) => call[1] === 'release').length, 0, 'browser and other PC share one code');
  assert.equal(calls.filter((call) => call[1] === 'ensure').length, 1, 'switching tabs does not re-request it');
  assert.deepEqual(
    [...dialog.querySelectorAll('.conn-steps li')].map((li) => li.textContent),
    ['On that PC, go to Settings → Connection → Open another PC', 'Enter this code']
  );
  assert.equal(dialog.querySelector('.conn-address'), null);
  assert.equal(dialog.querySelector('.conn-code-tile b').textContent, '716·386');
  assert.deepEqual(
    [...dialog.querySelectorAll('footer button')].map((b) => b.textContent),
    ['Close']
  );

  await click(tab('Phone'));
  assert.equal(calls.filter((call) => call[1] === 'release').length, 0, 'every view shares the one code');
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

test('the unsupported state arrives in the remote section, not as a second answer', async (t) => {
  const listeners = new Set();
  const empty = { snapshot: async () => ({ status: 'ready', entries: [] }), subscribe: () => () => undefined };
  installSectionStore({
    snapshot: async () => ({ status: 'ready', entries: [] }),
    subscribe: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  });
  t.after(() => installSectionStore(empty));
  const { document } = await mount(t, { pairCode: () => Promise.resolve(null) });
  await click(buttonNamed(document, 'Connect a device'));
  assert.ok(document.querySelector('.conn-code-tile--loading'));
  await act(async () => {
    const entry = { section: 'remote', key: null, revision: 1, value: { pairCode: null, pairCodeUnsupported: true } };
    for (const listener of [...listeners])
      listener({ kind: 'sections', changes: [{ section: 'remote', key: null, entry }] });
  });
  assert.equal(document.querySelector('.conn-code-tile--na').textContent, 'Codes aren’t available right now');
});

test('a pending code request shows the loading tile; the code and its replacement arrive in the remote section, with no re-ask', async (t) => {
  const listeners = new Set();
  const empty = { snapshot: async () => ({ status: 'ready', entries: [] }), subscribe: () => () => undefined };
  installSectionStore({
    snapshot: async () => ({ status: 'ready', entries: [] }),
    subscribe: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  });
  t.after(() => installSectionStore(empty));
  let revision = 0;
  const publish = (pairCode) =>
    act(async () => {
      const entry = { section: 'remote', key: null, revision: ++revision, value: { pairCode } };
      for (const listener of [...listeners])
        listener({ kind: 'sections', changes: [{ section: 'remote', key: null, entry }] });
    });
  const asks = [];
  const { document } = await mount(t, {
    pairCode: (action) => {
      asks.push(action);
      return Promise.resolve(null);
    },
  });
  await click(buttonNamed(document, 'Connect a device'));
  assert.ok(document.querySelector('[aria-label="Getting a code…"].conn-code-tile--loading'));
  assert.equal(document.querySelector('button[aria-label="New code"]').disabled, true);
  assert.ok(document.querySelector('button[aria-label="New code"]').matches('.mx-icon-button'));
  await publish({ code: '482917', expiresAt: Date.now() + 200_000 });
  assert.equal(document.querySelector('.conn-code-tile b').textContent, '482·917');
  await publish({ code: '731205', expiresAt: Date.now() + 200_000 });
  assert.equal(document.querySelector('.conn-code-tile b').textContent, '731·205', 'the next code is pushed on expiry');
  assert.deepEqual(asks, ['ensure'], 'the code was asked for once');
});

for (const [label, answer] of [
  ['{ unsupported: true }', { unsupported: true }],
  ['a missing result', undefined],
]) {
  test(`a relay without codes (${label}) puts the note in the code slot`, async (t) => {
    const { document } = await mount(t, { pairCode: () => Promise.resolve(answer) });
    await click(buttonNamed(document, 'Connect a device'));
    await settle();
    const dialog = document.querySelector('.mx-dialog-card');
    assert.equal(dialog.querySelector('.conn-code-tile--na').textContent, 'Codes aren’t available right now');
    assert.equal(dialog.querySelector('.conn-code-meta'), null);
    assert.ok(dialog.textContent.includes('This connection server doesn’t support codes.'));
  });
}

test('Escape closes the Connect dialog and focus returns to the opener', async (t) => {
  const { document, window } = await mount(t);
  const opener = buttonNamed(document, 'Connect a device');
  opener.focus();
  await click(opener);
  assert.ok(document.querySelector('.mx-dialog-card').contains(document.activeElement));
  await pressEscape(document, window);
  assert.equal(document.querySelector('.mx-dialog-card'), null);
  assert.equal(document.activeElement, opener);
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

test('Open another PC: a wrong code turns the boxes red with a message; Enter again clears it', async (t) => {
  const { document, api } = await mount(t);
  api.connectRemoteHostByCode = () => Promise.reject(new Error('bad code'));
  await click(buttonNamed(document, 'Open another PC'));
  const dialog = document.querySelector('.mx-dialog-card');
  await typeInto(dialog.querySelector('input[name="code"]'), '482917');
  await settle();
  assert.equal(dialog.querySelectorAll('.conn-otp > span.is-error').length, 6);
  assert.equal(dialog.querySelector('.conn-field-msg--error').textContent, 'The code is wrong or has expired.');
  assert.deepEqual(
    [...dialog.querySelectorAll('footer button')].map((b) => b.textContent),
    ['Cancel', 'Enter again']
  );
  await click(buttonNamed(document, 'Enter again'));
  assert.equal(dialog.querySelectorAll('.conn-otp > span.is-error').length, 0);
  assert.equal(dialog.querySelector('input[name="code"]').value, '');
  await click(buttonNamed(document, 'Cancel'));
  assert.equal(document.querySelector('.mx-dialog-card'), null);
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

test('Connect SSH server belongs to desktop windows: a client without the SSH connect call has none', async (t) => {
  const { document } = await mount(t, {});
  assert.equal(buttonNamed(document, 'Connect SSH server'), undefined);
});

test('a window that can connect SSH servers shows the button and opens the connect dialog', async (t) => {
  const dom = installTestDom(t, DOM);
  const made = makeApi({});
  made.api.sshConnect = () => Promise.resolve({});
  t.after(() => updateClaimQueue(() => []));
  await act(async () => dom.root.render(React.createElement(ConnectionPanel, { api: made.api })));
  await settle();
  const button = buttonNamed(dom.document, 'Connect SSH server');
  assert.ok(button);
  await click(button);
  assert.ok(dom.document.querySelector('.mx-dialog-card'));
});

// Last in this file: it turns the page's timeline on, which no earlier test's surface has.
test('a phone’s Connection panel lists its recent connection waits, each copyable as text', async (t) => {
  const dom = installTestDom(t, { ...DOM, expose: [...DOM.expose, 'navigator'] });
  const copied = [];
  Object.defineProperty(dom.window.navigator, 'clipboard', {
    configurable: true,
    value: { writeText: async (text) => void copied.push(text) },
  });
  dom.window.mixdogNative = { platform: 'ios', version: '1.5.0' };
  const { connectionTimeline, installConnectionTimeline } = await import('../remote-connection-timeline.ts');
  installConnectionTimeline();
  const timeline = connectionTimeline();
  const connect = () => {
    timeline.dialing();
    timeline.created();
    timeline.encrypting();
    timeline.encrypting();
    timeline.ready();
    timeline.initialized();
    timeline.synced();
  };
  timeline.coverHidden();
  timeline.begin('cold');
  connect();
  await new Promise((r) => setTimeout(r, 30));
  timeline.begin('redial', 'network changed');
  connect();
  await new Promise((r) => setTimeout(r, 30));

  await act(async () => dom.root.render(React.createElement(ConnectionPanel, { api: {} })));
  const blocks = [...dom.document.querySelectorAll('.conn-timeline-block')].map((el) => el.textContent);
  assert.equal(blocks.length, 2);
  assert.match(
    blocks[0],
    /^redial \(network changed\) · \d\d:\d\d:\d\d · total \d+ms\ndial +\+\d+ms +\(\d+\)\nopen +\+\d+ms +\(\d+\)\nchallenge .*\nusable +\+\d+ms +\(\d+\)$/su
  );
  assert.match(blocks[1], /^cold · \d\d:\d\d:\d\d · total \d+ms\npage-load +\+\d+ms +\(\d+\)\ndial +\+\d+ms/u);

  const copyButtons = [...dom.document.querySelectorAll('.conn-timeline-item button')];
  assert.equal(copyButtons.length, 2);
  await click(copyButtons[0]);
  await settle();
  assert.equal(copied.length, 1);
  assert.equal(copied[0], blocks[0]);
});
