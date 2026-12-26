import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { rowTitled } from '../test-support/parts.mjs';
import { installTestDom } from '../test-support/test-dom.mjs';
import { useConnectionsCore } from '../test-support/connections-core-mock.mjs';

const { SshHostSettingsDialog } = await import('./ssh-host-dialogs.tsx');

const DOM = { rootId: 'root', expose: ['HTMLElement', 'Node', 'KeyboardEvent', 'Event', 'FormData'] };
const HOST = { id: 'h1', name: 'build-box', target: 'dev@build-box', lastConnectedAt: 1, open: true };
const SERVER_LOGINS = {
  connected: true,
  modelLogin: 'server',
  busySessions: 0,
  providers: [
    { id: 'anthropic-oauth', name: 'Claude', kind: 'oauth', signedIn: true, identity: 'you@example.com' },
    { id: 'openai', name: 'OpenAI', kind: 'api', signedIn: true },
    { id: 'gemini-oauth', name: 'Gemini', kind: 'oauth', signedIn: false },
  ],
};

const settle = () =>
  act(async () => {
    await new Promise((done) => setTimeout(done, 0));
  });
const click = (element) => act(async () => element.click());
const buttonNamed = (document, name) => [...document.querySelectorAll('button')].find((b) => b.textContent === name);
const typeInto = async (input, value) => {
  const set = Object.getOwnPropertyDescriptor(input.constructor.prototype, 'value').set;
  await act(async () => {
    set.call(input, value);
    input.dispatchEvent(new input.ownerDocument.defaultView.Event('input', { bubbles: true }));
  });
};
const submit = (form) =>
  act(async () => {
    form.dispatchEvent(new form.ownerDocument.defaultView.Event('submit', { bubbles: true, cancelable: true }));
  });

async function mount(t, { host = HOST, logins = SERVER_LOGINS, ...extra } = {}) {
  const dom = installTestDom(t, DOM);
  const calls = [];
  let closed = 0;
  const api = {
    readCapabilities: () => Promise.resolve([{ ok: true, value: { oauth: [], api: [] } }]),
    sshServerLogins: async (id) => {
      calls.push(['logins', id]);
      return logins;
    },
    sshUpdateHostSettings: async (id, settings) => {
      calls.push(['settings', id, settings]);
      return [];
    },
    ...extra,
  };
  // biome-ignore lint/correctness/useHookAtTopLevel: useConnectionsCore is a test mock setter, not a React hook
  useConnectionsCore(api);
  await act(async () =>
    dom.root.render(
      React.createElement(SshHostSettingsDialog, {
        api,
        host,
        onSaved: () => calls.push(['saved']),
        onClose: () => {
          closed += 1;
        },
      })
    )
  );
  await settle();
  return { ...dom, api, calls, closed: () => closed };
}

const radio = (document, value) => document.querySelector(`.mx-choices input[value="${value}"]`);

test("model login: this PC's accounts by default, with the provider list; nothing to confirm when it is kept", async (t) => {
  const { document, calls } = await mount(t, { logins: { ...SERVER_LOGINS, modelLogin: 'pc', providers: null } });
  assert.ok(document.querySelector('[role="radiogroup"][aria-label="Model login"]'));
  assert.equal(radio(document, 'pc').checked, true);
  assert.ok(rowTitled('Models this server can use'), 'the models this server can use stay as they are');
  assert.equal(buttonNamed(document, 'Manage server logins'), undefined);
  await click(buttonNamed(document, 'Save'));
  await settle();
  assert.equal(calls.at(-2)[2].modelLogin, 'pc');
  assert.deepEqual(calls.at(-1), ['saved']);
});

test('model login: switching to server accounts asks once, naming the running sessions, then saves', async (t) => {
  const { document, calls } = await mount(t, {
    logins: { connected: true, modelLogin: 'pc', busySessions: 1, providers: null },
  });
  await click(radio(document, 'server'));
  assert.equal(rowTitled('Models this server can use'), null, "this PC's provider list belongs to this PC's accounts");
  assert.match(rowTitled('Server accounts').textContent, /After saving/);
  assert.equal(buttonNamed(document, 'Manage server logins').disabled, true);
  await click(buttonNamed(document, 'Save'));
  const dialog = document.querySelector('.mx-dialog-card');
  assert.equal(dialog.getAttribute('role'), 'alertdialog');
  assert.equal(dialog.querySelector('h2').textContent, 'Switch to server accounts?');
  assert.match(
    dialog.querySelector('.ssh-warn').textContent,
    /The app on the server restarts, and 1 running session stops\./
  );
  assert.equal(
    calls.some((call) => call[0] === 'settings'),
    false,
    'nothing is saved before the answer'
  );
  assert.equal(document.activeElement, buttonNamed(document, 'Cancel'), 'a stray Enter stops no running work');
  // Cancel goes back to the settings with the choice kept.
  await click(buttonNamed(document, 'Cancel'));
  assert.equal(radio(document, 'server').checked, true);
  await click(buttonNamed(document, 'Save'));
  await click(buttonNamed(document, 'Change'));
  await settle();
  const saved = calls.filter((call) => call[0] === 'settings');
  assert.equal(saved.length, 1);
  assert.equal(saved[0][2].modelLogin, 'server');
});

test("model login: switching back to this PC's accounts asks too", async (t) => {
  const { document, calls } = await mount(t, { host: { ...HOST, settings: { modelLogin: 'server' } } });
  assert.equal(radio(document, 'server').checked, true);
  assert.match(rowTitled('Server accounts').textContent, /2 server logins · Claude, OpenAI/);
  await click(radio(document, 'pc'));
  await click(buttonNamed(document, 'Save'));
  assert.equal(document.querySelector('.mx-dialog-card h2').textContent, 'Switch to this PC’s accounts?');
  assert.match(document.querySelector('.ssh-warn').textContent, /any running sessions stop/);
  await click(buttonNamed(document, 'Change'));
  await settle();
  assert.equal(calls.find((call) => call[0] === 'settings')[2].modelLogin, 'pc');
});

const SERVER_HOST = { ...HOST, settings: { modelLogin: 'server' } };

async function openServerLogins(t, extra = {}) {
  const mounted = await mount(t, { host: SERVER_HOST, ...extra });
  await click(buttonNamed(mounted.document, 'Manage server logins'));
  await settle();
  return mounted;
}

const loginRow = (document, index) => document.querySelectorAll('.mx-row')[index];

test('server logins: each provider lists its state and the actions that fit it', async (t) => {
  const { document } = await openServerLogins(t);
  assert.equal(document.querySelector('.mx-dialog-card h2').textContent, 'build-box logins');
  const rows = [...document.querySelectorAll('.mx-row')].map((row) => [
    row.querySelector('.mixdog-settings__row-title').textContent,
    row.querySelector('.mixdog-settings__row-desc').textContent,
    [...row.querySelectorAll('button')].map((button) => button.textContent),
  ]);
  assert.deepEqual(rows, [
    ['Claude', 'Subscription · you@example.com', ['Log out']],
    ['OpenAI', 'API key', ['Change', 'Log out']],
    ['Gemini', 'Not signed in', ['Log in']],
  ]);
});

test('server logins: a subscription login opens the steps, and the pasted address completes it', async (t) => {
  let logins = SERVER_LOGINS;
  const flows = [];
  const { document } = await openServerLogins(t, {
    sshServerLogins: () => Promise.resolve(logins),
    sshServerLoginBegin: async (id, provider) => {
      flows.push(['begin', id, provider]);
      return { flowId: 'f1', provider, state: 'pending', url: 'https://x', error: null, forwarded: true };
    },
    sshServerLoginStatus: () =>
      Promise.resolve({
        flowId: 'f1',
        provider: 'gemini-oauth',
        state: 'pending',
        url: null,
        error: null,
        forwarded: true,
      }),
    sshServerLoginComplete: (id, flowId, address) => {
      flows.push(['complete', id, flowId, address]);
      logins = {
        ...SERVER_LOGINS,
        providers: SERVER_LOGINS.providers.map((provider) => ({ ...provider, signedIn: true })),
      };
      return Promise.resolve({
        flowId,
        provider: 'gemini-oauth',
        state: 'complete',
        url: null,
        error: null,
        forwarded: false,
      });
    },
    sshServerLoginCancel: async () => undefined,
  });
  await click(loginRow(document, 2).querySelector('button'));
  await settle();
  assert.deepEqual(flows.at(-1), ['begin', 'h1', 'gemini-oauth']);
  const steps = [...document.querySelectorAll('.ssh-login-codebox li')].map((item) => item.textContent);
  assert.deepEqual(steps, [
    'When the browser opens, sign in to Gemini.',
    'When the sign-in finishes, it is passed to the server automatically.',
    'If the browser shows “can’t connect”, paste the address from its address bar below.',
  ]);
  const address = document.querySelector('.ssh-login-codebox input');
  await typeInto(address, 'http://localhost:1455/auth/callback?code=x');
  await submit(address.form);
  await settle();
  assert.deepEqual(flows.at(-1), ['complete', 'h1', 'f1', 'http://localhost:1455/auth/callback?code=x']);
  assert.equal(document.querySelector('.ssh-login-codebox'), null, 'the steps close once the login is done');
  const details = [...document.querySelectorAll('.mx-row .mixdog-settings__row-desc')].map(
    (small) => small.textContent
  );
  assert.deepEqual(details, ['Subscription · you@example.com', 'API key', 'Subscription']);
});

test('server logins: an API key typed here is stored on the server, trimmed', async (t) => {
  const flows = [];
  const { document } = await openServerLogins(t, {
    sshServerLoginSaveKey: async (id, provider, key) => {
      flows.push(['key', id, provider, key]);
    },
  });
  await click(loginRow(document, 1).querySelector('button'));
  const key = document.querySelector('.mx-dialog-card form input[type="password"]');
  await typeInto(key, ' sk-new ');
  await submit(key.form);
  await settle();
  assert.deepEqual(flows, [['key', 'h1', 'openai', 'sk-new']]);
});

test('server logins: a log-out goes to the server', async (t) => {
  const flows = [];
  const { document } = await openServerLogins(t, {
    sshServerLoginLogout: async (id, provider) => {
      flows.push(['logout', id, provider]);
    },
  });
  await click(loginRow(document, 0).querySelector('button'));
  await settle();
  assert.deepEqual(flows, [['logout', 'h1', 'anthropic-oauth']]);
});

test('server logins: closing goes back to the settings without saving them', async (t) => {
  const { document, calls } = await openServerLogins(t);
  await click(buttonNamed(document, 'Close'));
  assert.equal(document.querySelector('.mx-dialog-card h2').textContent, 'build-box settings');
  assert.equal(
    calls.some((call) => call[0] === 'settings'),
    false
  );
});

test('server logins: closing with a login pending cancels it on the server', async (t) => {
  const cancelled = [];
  const { document } = await mount(t, {
    host: { ...HOST, settings: { modelLogin: 'server' } },
    sshServerLoginBegin: (_id, provider) =>
      Promise.resolve({ flowId: 'f9', provider, state: 'pending', url: 'https://x', error: null, forwarded: false }),
    sshServerLoginStatus: () => new Promise(() => undefined),
    sshServerLoginCancel: async (id, flowId) => {
      cancelled.push([id, flowId]);
    },
  });
  await click(buttonNamed(document, 'Manage server logins'));
  await settle();
  await click(document.querySelectorAll('.mx-row')[2].querySelector('button'));
  await settle();
  assert.match(document.querySelector('.ssh-login-codebox').textContent, /or the code it shows/);
  await click(buttonNamed(document, 'Close'));
  await settle();
  assert.deepEqual(cancelled, [['h1', 'f9']]);
});

test('server logins: a login whose start answers after the dialog closed is cancelled then', async (t) => {
  const cancelled = [];
  let answerBegin;
  const dom = await mount(t, {
    host: { ...HOST, settings: { modelLogin: 'server' } },
    sshServerLoginBegin: () =>
      new Promise((resolve) => {
        answerBegin = resolve;
      }),
    sshServerLoginStatus: () => new Promise(() => undefined),
    sshServerLoginCancel: async (id, flowId) => {
      cancelled.push([id, flowId]);
    },
  });
  const { document } = dom;
  await click(buttonNamed(document, 'Manage server logins'));
  await settle();
  await click(document.querySelectorAll('.mx-row')[2].querySelector('button'));
  assert.equal(typeof answerBegin, 'function', 'the start is still on its way');
  // The whole dialog goes before the server answers.
  await act(async () => dom.root.unmount());
  assert.deepEqual(cancelled, [], 'no flow to cancel yet');
  await act(async () =>
    answerBegin({
      flowId: 'f7',
      provider: 'gemini-oauth',
      state: 'pending',
      url: 'https://x',
      error: null,
      forwarded: true,
    })
  );
  await settle();
  assert.deepEqual(cancelled, [['h1', 'f7']], 'the late login and its forward are cancelled');
});

const IPC = (channel, message) => new Error(`Error invoking remote method '${channel}': Error: ${message}`);

test('server logins: a status rejection before dispatch keeps the owning flow until the server reports it unknown', async (t) => {
  const cancelled = [];
  const status = Promise.withResolvers();
  let reads = 0;
  const { document } = await mount(t, {
    host: { ...HOST, settings: { modelLogin: 'server' } },
    sshServerLoginBegin: async () => ({
      flowId: 'f5',
      provider: 'gemini-oauth',
      state: 'pending',
      forwarded: true,
    }),
    sshServerLoginStatus: async () => {
      if (++reads === 1) throw new Error('This window has no connection to the core.');
      return await status.promise;
    },
    sshServerLoginCancel: async (...args) => {
      cancelled.push(args);
    },
  });
  await click(buttonNamed(document, 'Manage server logins'));
  await click(document.querySelectorAll('.mx-row')[2].querySelector('button'));
  assert.equal(reads, 1);
  assert.ok(document.querySelector('.ssh-login-codebox'));
  assert.deepEqual(cancelled, []);
  const view = document.defaultView;
  await act(async () => view.dispatchEvent(new view.Event('focus')));
  assert.equal(reads, 2);
  await act(async () => {
    status.reject(IPC('mixdog:ssh-server-login-status', 'OAuth login flow is no longer available.'));
    await status.promise.catch(() => undefined);
  });
  assert.equal(document.querySelector('.ssh-login-codebox'), null);
  assert.equal(document.querySelector('[role="alert"]').textContent, 'OAuth login flow is no longer available.');
  assert.deepEqual(cancelled, []);
});

test('server logins: a server that disconnects mid-login closes the steps and shows the connect-first note, not the list', async (t) => {
  const cancelled = [];
  let connected = true;
  const { document } = await mount(t, {
    host: { ...HOST, settings: { modelLogin: 'server' } },
    sshServerLogins: async () =>
      connected ? SERVER_LOGINS : { connected: false, modelLogin: null, busySessions: null, providers: null },
    sshServerLoginBegin: (_id, provider) =>
      Promise.resolve({ flowId: 'f5', provider, state: 'pending', url: 'https://x', error: null, forwarded: true }),
    sshServerLoginStatus: async () => {
      if (!connected)
        throw IPC('mixdog:ssh-server-login-status', 'connect-first: Connect to build-box to manage its logins.');
      return { flowId: 'f5', provider: 'gemini-oauth', state: 'pending', url: null, error: null, forwarded: true };
    },
    sshServerLoginCancel: async (id, flowId) => {
      cancelled.push([id, flowId]);
    },
  });
  await click(buttonNamed(document, 'Manage server logins'));
  await settle();
  await click(document.querySelectorAll('.mx-row')[2].querySelector('button'));
  await settle();
  assert.ok(document.querySelector('.ssh-login-codebox'));
  // The initial read sees a pending flow; the next read sees the disconnect.
  connected = false;
  const view = document.defaultView;
  await act(async () => void view.dispatchEvent(new view.Event('focus')));
  await settle();
  assert.equal(document.querySelector('.ssh-login-codebox'), null, 'the steps close');
  assert.equal(document.querySelector('.mx-row'), null, 'no provider list or Log in buttons');
  assert.equal(buttonNamed(document, 'Log in'), undefined);
  assert.equal(document.querySelector('[role="alert"]'), null, 'the note replaces the raw error');
  assert.ok(
    [...document.querySelectorAll('.conn-note')].some(
      (note) => note.textContent === 'Connect to build-box to manage its logins.'
    )
  );
  assert.deepEqual(cancelled, [['h1', 'f5']]);
});

test('server logins: a late answer for an earlier login does not end the one started after it', async (t) => {
  let release;
  const providers = [
    { id: 'a-oauth', name: 'Alpha', kind: 'oauth', signedIn: false },
    { id: 'b-oauth', name: 'Beta', kind: 'oauth', signedIn: false },
  ];
  const { document } = await mount(t, {
    host: { ...HOST, settings: { modelLogin: 'server' } },
    logins: { ...SERVER_LOGINS, providers },
    sshServerLoginBegin: async (_id, provider) => ({
      flowId: provider === 'a-oauth' ? 'fa' : 'fb',
      provider,
      state: 'pending',
      url: 'https://x',
      error: null,
      forwarded: false,
    }),
    sshServerLoginComplete: (_id, flowId) =>
      new Promise((done) => {
        release = () =>
          done({ flowId, provider: 'a-oauth', state: 'complete', url: null, error: null, forwarded: false });
      }),
    sshServerLoginStatus: async (_id, flowId) => ({
      flowId,
      provider: flowId === 'fa' ? 'a-oauth' : 'b-oauth',
      state: 'pending',
      forwarded: false,
    }),
    sshServerLoginCancel: async () => undefined,
  });
  await click(buttonNamed(document, 'Manage server logins'));
  await settle();
  await click(document.querySelectorAll('.mx-row')[0].querySelector('button'));
  await settle();
  const address = document.querySelector('.ssh-login-codebox input');
  await typeInto(address, 'http://localhost:1455/cb?code=x');
  await submit(address.form);
  await click(document.querySelectorAll('.mx-row')[1].querySelector('button'));
  await settle();
  assert.match(document.querySelector('.ssh-login-codebox li').textContent, /sign in to Beta/);
  await act(async () => release());
  await settle();
  assert.match(document.querySelector('.ssh-login-codebox li')?.textContent ?? '', /sign in to Beta/);
});

test('server logins: a device code is shown, and paste controls only where manual completion is supported', async (t) => {
  const { document } = await mount(t, {
    host: { ...HOST, settings: { modelLogin: 'server' } },
    sshServerLoginBegin: async (_id, provider) => ({
      flowId: 'f7',
      provider,
      state: 'pending',
      url: 'https://muse.example/device',
      error: null,
      forwarded: false,
      userCode: 'ABCD-1234',
      manualCodeSupported: false,
    }),
    sshServerLoginStatus: async () => ({
      flowId: 'f7',
      provider: 'gemini-oauth',
      state: 'pending',
      forwarded: false,
    }),
    sshServerLoginCancel: async () => undefined,
  });
  await click(buttonNamed(document, 'Manage server logins'));
  await settle();
  await click(document.querySelectorAll('.mx-row')[2].querySelector('button'));
  await settle();
  const steps = [...document.querySelectorAll('.ssh-login-codebox li')].map((item) => item.textContent);
  assert.deepEqual(steps, [
    'When the browser opens, sign in to Gemini.',
    'When the browser asks for a code, enter ABCD-1234.',
  ]);
  assert.equal(document.querySelector('.ssh-login-codebox input'), null);
});

test('server logins: the status read settles a flow even if a pending push arrived during the read', async (t) => {
  const status = Promise.withResolvers();
  const pending = { flowId: 'f6', provider: 'gemini-oauth', state: 'pending', forwarded: false };
  let push;
  const { document, calls } = await mount(t, {
    host: { ...HOST, settings: { modelLogin: 'server' } },
    sshServerLoginBegin: async () => pending,
    sshServerLoginStatus: () => status.promise,
    subscribeSshServerLoginUpdated: (listener) => {
      push = listener;
      return () => undefined;
    },
  });
  await click(buttonNamed(document, 'Manage server logins'));
  await click(document.querySelectorAll('.mx-row')[2].querySelector('button'));
  assert.ok(document.querySelector('.ssh-login-codebox'));
  await act(async () => push({ id: 'h1', flow: { ...pending, forwarded: true } }));
  const reads = calls.filter(([name]) => name === 'logins').length;
  await act(async () => status.resolve({ ...pending, state: 'complete' }));
  assert.equal(document.querySelector('.ssh-login-codebox'), null);
  assert.equal(calls.filter(([name]) => name === 'logins').length, reads + 1);
});

test('server logins: a refusal shows without the IPC envelope', async (t) => {
  const { document } = await mount(t, {
    host: { ...HOST, settings: { modelLogin: 'server' } },
    sshServerLoginBegin: () =>
      Promise.reject(
        IPC(
          'mixdog:ssh-server-login-begin',
          "pc-accounts: build-box uses this PC's accounts. Switch it to server accounts to manage its logins."
        )
      ),
  });
  await click(buttonNamed(document, 'Manage server logins'));
  await settle();
  await click(document.querySelectorAll('.mx-row')[2].querySelector('button'));
  await settle();
  assert.equal(
    document.querySelector('[role="alert"]').textContent,
    'build-box uses this PC’s accounts. Switch it to server accounts to manage its logins.'
  );
});

test('server logins: an API key kept in the server’s private file says so', async (t) => {
  const { document } = await mount(t, {
    host: { ...HOST, settings: { modelLogin: 'server' } },
    sshServerLogins: async () => ({
      ...SERVER_LOGINS,
      providers: [
        { id: 'openai', name: 'OpenAI', kind: 'api', signedIn: true, storedInPrivateFile: true },
        { id: 'xai', name: 'xAI', kind: 'api', signedIn: true },
      ],
    }),
  });
  await click(buttonNamed(document, 'Manage server logins'));
  await settle();
  const rows = [...document.querySelectorAll('.mx-row .mixdog-settings__row-desc')].map((small) => small.textContent);
  assert.deepEqual(rows, ['API key · stored in a private file', 'API key']);
});

const CUSTOM_PROVIDERS = [
  { id: 'custom-a', name: 'Acme', kind: 'api', signedIn: true, custom: true },
  { id: 'custom-b', name: 'Gateway', kind: 'api', signedIn: true, custom: true, keyless: true },
  { id: 'custom-c', name: 'Fresh', kind: 'api', signedIn: false, custom: true },
  { id: 'custom-d', name: 'Envy', kind: 'api', signedIn: true, custom: true, fromEnvironment: true },
  { id: 'openai', name: 'OpenAI', kind: 'api', signedIn: true },
];

async function openCustomProviders(t) {
  const calls = [];
  const mounted = await openServerLogins(t, {
    sshServerLogins: async () => ({ ...SERVER_LOGINS, providers: CUSTOM_PROVIDERS }),
    sshServerLoginRemoveCustom: async (id, provider) => {
      calls.push(['remove', id, provider]);
    },
  });
  return { ...mounted, removed: calls };
}

test('server logins: keyless and environment-key providers have no key action', async (t) => {
  const { document } = await openCustomProviders(t);
  const rows = [...document.querySelectorAll('.mx-row')];
  const labels = (row) => [...row.querySelectorAll('button')].map((button) => button.textContent);
  assert.deepEqual(labels(rows[0]), ['Change', 'Delete']);
  assert.deepEqual(labels(rows[1]), ['Delete'], 'a keyless custom provider can be removed but has no key controls');
  assert.equal(rows[1].querySelector('.mixdog-settings__row-desc').textContent, 'No API key needed');
  assert.deepEqual(labels(rows[2]), ['Log in']);
  assert.deepEqual(labels(rows[3]), [], 'an environment key has no key action');
  assert.equal(
    rows[3].querySelector('.mixdog-settings__row-desc').textContent,
    'API key · from the server’s environment'
  );
  assert.deepEqual(labels(rows[4]), ['Change', 'Log out']);
});

test('server logins: a custom provider is deleted only after the answer', async (t) => {
  const { document, removed } = await openCustomProviders(t);
  await click(buttonNamed(loginRow(document, 0), 'Delete'));
  assert.equal(document.querySelector('.mx-dialog-card h2').textContent, 'Delete custom provider?');
  assert.match(document.querySelector('.mx-dialog-card').textContent, /Remove Acme and its saved API key/);
  assert.deepEqual(removed, [], 'nothing is deleted before the answer');
  await click(buttonNamed(document, 'Cancel'));
  await settle();
  assert.deepEqual(removed, [], 'cancel keeps the provider');
  assert.equal(document.querySelectorAll('.mx-row').length, 5);
  await click(buttonNamed(loginRow(document, 0), 'Delete'));
  await click(buttonNamed(document, 'Delete'));
  await settle();
  assert.deepEqual(removed, [['remove', HOST.id, 'custom-a']]);
});

test('server logins: a keyless custom provider is removed after confirmation', async (t) => {
  const { document, removed } = await openCustomProviders(t);
  await click(buttonNamed(loginRow(document, 1), 'Delete'));
  assert.match(document.querySelector('.mx-dialog-card').textContent, /Remove Gateway and its saved API key/);
  await click(buttonNamed(document, 'Delete'));
  await settle();
  assert.deepEqual(removed, [['remove', HOST.id, 'custom-b']]);
});

test('server logins: a server whose credential storage is unsafe shows its repair hint and folder, secret-free', async (t) => {
  const keychain = {
    state: 'unsafe-store',
    kind: 'owner',
    message: 'The private secrets folder belongs to another user — change its owner (chown).',
    path: '/home/dev/.mixdog/secrets',
  };
  const { document } = await mount(t, {
    host: { ...HOST, settings: { modelLogin: 'server' } },
    logins: { ...SERVER_LOGINS, keychain },
  });
  await click(buttonNamed(document, 'Manage server logins'));
  await settle();
  const alert = document.querySelector('[role="alert"][data-keychain-state="unsafe-store"]');
  assert.ok(alert, 'the dialog shows the server credential issue');
  assert.equal(alert.getAttribute('data-keychain-kind'), 'owner');
  assert.match(alert.textContent, /change its owner/);
  assert.equal(alert.querySelector('code').textContent, '/home/dev/.mixdog/secrets');
});

test('server logins: no credential alert without an issue', async (t) => {
  const { document } = await mount(t, { host: { ...HOST, settings: { modelLogin: 'server' } } });
  await click(buttonNamed(document, 'Manage server logins'));
  await settle();
  assert.equal(document.querySelector('[data-keychain-state]'), null);
});

test('server logins: only an environment key with nothing stored is read-only; a stored key keeps Change and Log out', async (t) => {
  const { document } = await mount(t, {
    host: { ...HOST, settings: { modelLogin: 'server' } },
    logins: {
      ...SERVER_LOGINS,
      providers: [
        {
          id: 'openai',
          name: 'OpenAI',
          kind: 'api',
          signedIn: true,
          credentialSource: 'environment',
          fromEnvironment: true,
        },
        {
          id: 'xai',
          name: 'xAI',
          kind: 'api',
          signedIn: true,
          credentialSource: 'private-file',
          storedInPrivateFile: true,
        },
        { id: 'groq', name: 'Groq', kind: 'api', signedIn: true, credentialSource: 'environment' },
      ],
    },
  });
  await click(buttonNamed(document, 'Manage server logins'));
  await settle();
  const [env, file, shadowed] = document.querySelectorAll('.mx-row');
  assert.deepEqual(
    [...shadowed.querySelectorAll('button')].map((b) => b.textContent),
    ['Change', 'Log out']
  );
  assert.equal(env.querySelector('.mixdog-settings__row-desc').textContent, 'API key · from the server’s environment');
  assert.equal(env.querySelectorAll('button').length, 0, 'the environment key is read-only');
  assert.equal(file.querySelector('.mixdog-settings__row-desc').textContent, 'API key · stored in a private file');
  assert.deepEqual(
    [...file.querySelectorAll('button')].map((b) => b.textContent),
    ['Change', 'Log out']
  );
});
