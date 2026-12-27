import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { enter, rowTitled } from '../test-support/parts.mjs';
import { installTestDom } from '../test-support/test-dom.mjs';
import { useConnectionsCore } from '../test-support/connections-core-mock.mjs';
import { updateClaimQueue } from '../remote-claim-store.ts';
import { setCachedConnectionInfo } from './connection-info.ts';

const { ConnectionPanel } = await import('./connection-panel.tsx');
const { SshConnectDialog } = await import('./ssh-connect-dialog.tsx');

const DOM = { rootId: 'root', expose: ['HTMLElement', 'Node', 'KeyboardEvent', 'Event'] };
const SAVED = {
  id: 'h1',
  name: 'vps',
  target: 'root@vps.example.com',
  lastConnectedAt: Date.now() - 60_000,
  open: false,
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

/** A host API for the connect flow; every call is recorded. */
function makeApi({ check = { status: 'trusted' }, summary, ...overrides } = {}) {
  const calls = [];
  const listeners = new Set();
  const questionListeners = new Set();
  // Main mints the attempt at inspect time; connect/cancel/stop only name it.
  const targets = new Map();
  const requests = [];
  let issued = 0;
  const api = {
    sshConfigHosts: () =>
      Promise.resolve([
        { alias: 'gpu-box', detail: 'jae@10.0.0.21' },
        { alias: 'vps-main', detail: 'root@vps.example.com' },
        { alias: 'office-build', detail: 'dev@build.corp:2202' },
      ]),
    sshInspectHostKey: (target) => {
      calls.push(['inspect', target]);
      const attemptId = `attempt-${++issued}`;
      targets.set(attemptId, target);
      return Promise.resolve({ attemptId, check, ...(summary ? { summary } : {}) });
    },
    sshConnect: (request) => {
      requests.push(request);
      const target = targets.get(request.attemptId);
      calls.push(['connect', target, request.trustHostKey === true]);
      return Promise.resolve({ ok: true, host: { ...SAVED, target, open: true } });
    },
    sshCancel: (attemptId) => {
      calls.push(['cancel', targets.get(attemptId)]);
      return Promise.resolve();
    },
    sshAskpassReply: (attemptId, requestId, secret) => {
      calls.push(['reply', attemptId, requestId, secret]);
      return Promise.resolve();
    },
    subscribeSshProgress: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    subscribeSshAskpass: (listener) => {
      questionListeners.add(listener);
      return () => questionListeners.delete(listener);
    },
    ...overrides,
  };
  const progress = (phase, detail) => {
    const attemptId = api.lastAttempt;
    for (const listener of listeners) listener({ attemptId, phase, detail });
  };
  const connect = api.sshConnect;
  api.sshConnect = (request) => {
    api.lastAttempt = request.attemptId;
    return connect(request);
  };
  const ask = (question) => {
    for (const listener of questionListeners) listener(question);
  };
  // biome-ignore lint/correctness/useHookAtTopLevel: useConnectionsCore is a test mock setter, not a React hook
  useConnectionsCore(api);
  return { api, calls, progress, requests, ask };
}

async function mountDialog(t, options = {}, props = {}) {
  const dom = installTestDom(t, DOM);
  const made = makeApi(options);
  const closed = [];
  const connected = [];
  await act(async () =>
    dom.root.render(
      React.createElement(SshConnectDialog, {
        api: made.api,
        onClose: () => closed.push(true),
        onConnected: (host) => connected.push(host),
        ...props,
      })
    )
  );
  await settle();
  return { ...dom, ...made, closed, connected };
}

const dialogText = (document) => document.querySelector('.mx-dialog-card').textContent;
const dialogTitle = (document) => document.querySelector('.mx-dialog-name > h2').textContent;
const addressField = (document) => document.querySelector('input[role="combobox"]');
const startConnect = async (document, address = 'root@vps.example.com') => {
  await typeInto(addressField(document), address);
  await click(buttonNamed(document, 'Connect'));
  await settle();
};
const footerButtons = (document) =>
  [...document.querySelectorAll('.mx-dialog-card footer button')].map((b) => b.textContent);

test('B2/B3: the dialog says how to give a port, a valid address connects on Enter, and a malformed one shows the error and stays disabled', async (t) => {
  const { document, calls } = await mountDialog(t, { sshConfigHosts: () => Promise.resolve([]) });
  const input = addressField(document);
  await typeInto(input, 'root@123.45.67.89');
  assert.equal(
    document.querySelector('.mx-dialog-text').textContent,
    'If the port is not 22, enter user@server address:port.'
  );
  assert.equal(buttonNamed(document, 'Connect').disabled, false);
  await typeInto(input, 'root@123.45.67.89:22a');
  assert.equal(document.querySelector('[role="alert"]').textContent, 'The address format is not valid.');
  assert.equal(input.getAttribute('aria-invalid'), 'true');
  assert.equal(buttonNamed(document, 'Connect').disabled, true);
  await act(async () => enter(input));
  assert.deepEqual(calls, []);
  await typeInto(input, 'root@123.45.67.89');
  await act(async () => enter(input));
  await settle();
  assert.deepEqual(calls[0], ['inspect', 'root@123.45.67.89']);
});

test('Advanced options: an invalid key file shows inline, disables Connect and keeps the section open until fixed', async (t) => {
  const { document, calls } = await mountDialog(t, { sshConfigHosts: () => Promise.resolve([]) });
  await typeInto(addressField(document), 'root@123.45.67.89');
  const details = document.querySelector('details.mx-fold');
  assert.equal(details.open, false, 'starts collapsed');
  await click(details.querySelector('summary'));
  const keyInput = rowTitled('Login key file').querySelector('input');
  await typeInto(keyInput, '-oProxyCommand=x');
  assert.equal(details.querySelector('[role="alert"]').textContent, 'The key file must not start with "-".');
  assert.equal(buttonNamed(document, 'Connect').disabled, true);
  await click(details.querySelector('summary'));
  assert.equal(details.open, true, 'the summary does not collapse it while a field is invalid');
  await typeInto(keyInput, '~/.ssh/id_ed25519');
  assert.equal(details.open, true, 'nor does it shut on the one still typing in it');
  assert.equal(buttonNamed(document, 'Connect').disabled, false);
  assert.deepEqual(calls, []);
});

test('C2: an unknown server asks for confirmation first and connects only after Connect, which saves that key', async (t) => {
  const { document, calls, closed, requests } = await mountDialog(t, {
    sshConfigHosts: () => Promise.resolve([]),
    check: { status: 'unknown', fingerprint: 'SHA256:q3vXb7mPk2', keyType: 'ED25519' },
  });
  await startConnect(document, 'root@123.45.67.89');
  const dialog = document.querySelector('.mx-dialog-card');
  assert.equal(dialog.getAttribute('role'), 'alertdialog');
  assert.equal(dialog.querySelector('h2').textContent, 'First time connecting to this server');
  assert.equal(dialog.querySelector('code').textContent, 'SHA256:q3vXb7mPk2');
  assert.deepEqual(
    [...dialog.querySelectorAll('dt')].map((dt) => dt.textContent),
    ['Fingerprint', 'Key type']
  );
  assert.match(dialog.querySelector('dl').textContent, /ED25519/);
  assert.deepEqual(footerButtons(document), ['Cancel', 'Connect']);
  assert.equal(
    calls.some((call) => call[0] === 'connect'),
    false,
    'nothing connects before the user confirms'
  );
  await click(buttonNamed(document, 'Connect'));
  await settle();
  assert.deepEqual(calls.at(-1), ['connect', 'root@123.45.67.89', true]);
  assert.equal(closed.length, 1);
  // The confirmation rides on the attempt main opened: no second pre-check and
  // no address in the request, so the key shown is the key that gets saved.
  assert.deepEqual(calls.filter((call) => call[0] === 'inspect').length, 1);
  assert.deepEqual(requests, [{ attemptId: 'attempt-1', trustHostKey: true }]);
});

test('C2: Cancel on the host-key question connects nothing, releases the attempt and closes', async (t) => {
  const { document, calls, closed } = await mountDialog(t, {
    sshConfigHosts: () => Promise.resolve([]),
    check: { status: 'unknown', fingerprint: 'SHA256:x', keyType: 'ED25519' },
  });
  await startConnect(document, 'gpu-box');
  await click(buttonNamed(document, 'Cancel'));
  assert.equal(
    calls.some((call) => call[0] === 'connect'),
    false
  );
  assert.deepEqual(
    calls.filter((call) => call[0] === 'cancel'),
    [['cancel', 'gpu-box']],
    'the inspected key is dropped in main'
  );
  assert.equal(closed.length, 1);
});

test('closing while the key is still being read releases the attempt that comes back late', async (t) => {
  const pending = Promise.withResolvers();
  const { document, calls, closed } = await mountDialog(t, {
    sshConfigHosts: () => Promise.resolve([]),
    sshInspectHostKey: (target) => {
      calls.push(['inspect', target]);
      return pending.promise;
    },
  });
  await typeInto(addressField(document), 'gpu-box');
  await click(buttonNamed(document, 'Connect'));
  await click(buttonNamed(document, 'Cancel'));
  assert.equal(closed.length, 1);
  await act(async () =>
    pending.resolve({ attemptId: 'late', check: { status: 'unknown', fingerprint: 'SHA256:x', keyType: 'ED25519' } })
  );
  await settle();
  assert.equal(
    calls.some((call) => call[0] === 'connect'),
    false
  );
  assert.ok(
    calls.some((call) => call[0] === 'cancel'),
    'the late attempt is cancelled, not left in main'
  );
});

test('C5: a changed key is a block with both fingerprints and the ssh-keygen -R command', async (t) => {
  const { document, calls } = await mountDialog(t, {
    sshConfigHosts: () => Promise.resolve([]),
    check: {
      status: 'changed',
      previous: 'SHA256:old',
      current: 'SHA256:new',
      keyType: 'ED25519',
      host: '123.45.67.89',
      removeCommand: 'ssh-keygen -R "123.45.67.89"',
      replaceable: true,
    },
  });
  await startConnect(document, 'root@123.45.67.89');
  const dialog = document.querySelector('.mx-dialog-card');
  assert.equal(dialog.querySelector('h2').textContent, 'The server’s fingerprint has changed');
  assert.deepEqual(
    [...dialog.querySelectorAll('dt')].map((dt) => dt.textContent),
    ['Earlier', 'Current']
  );
  assert.deepEqual(
    [...dialog.querySelectorAll('dd code')].map((c) => c.textContent),
    ['SHA256:old', 'SHA256:new']
  );
  assert.deepEqual(footerButtons(document), ['Close']);
  assert.match(dialog.textContent, /ssh-keygen -R "123\.45\.67\.89"/);
  assert.equal(
    calls.some((call) => call[0] === 'connect'),
    false
  );
});

test('C3: a missing login key shows the two commands with copy buttons; Try again retries once the key is there', async (t) => {
  let attempts = 0;
  const failure = {
    kind: 'auth',
    keygen: 'ssh-keygen -t ed25519',
    register: 'ssh-copy-id root@123.45.67.89',
  };
  const { document, calls, closed, api } = await mountDialog(t, {
    sshConfigHosts: () => Promise.resolve([]),
  });
  const connect = api.sshConnect;
  api.sshConnect = (request) => {
    attempts += 1;
    if (attempts === 1) return Promise.resolve({ ok: false, failure });
    return connect(request);
  };
  await startConnect(document, 'root@123.45.67.89');
  const dialog = document.querySelector('.mx-dialog-card');
  assert.equal(dialog.querySelector('h2').textContent, 'Can’t sign in');
  assert.deepEqual(
    [...dialog.querySelectorAll('.conn-address code')].map((c) => c.textContent),
    [failure.keygen, failure.register]
  );
  assert.equal(dialog.querySelectorAll('.conn-address button').length, 2);
  assert.deepEqual(
    [...dialog.querySelectorAll('.conn-steps li')].map((li) => li.dataset.n),
    ['1', '2']
  );
  assert.deepEqual(footerButtons(document), ['Edit address', 'View log', 'Close', 'Try again']);
  assert.equal(attempts, 1, 'no automatic retry');
  await settle();
  assert.equal(attempts, 1);
  await click(buttonNamed(document, 'Try again'));
  await settle();
  assert.equal(attempts, 2);
  assert.equal(closed.length, 1);
  assert.deepEqual(calls.filter((call) => call[0] === 'inspect').length, 2, 'retry checks the host key again');
});

test('C6: another Mixdog asks before it is stopped; confirming connects again with a forced restart, Cancel goes back to the address', async (t) => {
  let attempts = 0;
  const running = { ok: false, failure: { kind: 'daemon-running', pid: 1667 } };
  const { document, calls, closed, api, requests } = await mountDialog(t, {
    sshConfigHosts: () => Promise.resolve([]),
  });
  const connect = api.sshConnect;
  api.sshConnect = (request) => {
    attempts += 1;
    return attempts <= 2 ? Promise.resolve(running) : connect(request);
  };
  await startConnect(document, 'root@123.45.67.89');
  const dialog = document.querySelector('.mx-dialog-card');
  assert.equal(dialog.getAttribute('role'), 'alertdialog');
  assert.equal(dialog.querySelector('h2').textContent, 'Stop the app on the server?');
  assert.match(dialog.querySelector('.mx-dialog-text').textContent, /\(process 1667\)/);
  assert.deepEqual(footerButtons(document), ['Cancel', 'Stop and connect']);
  await click(buttonNamed(document, 'Cancel'));
  assert.equal(attempts, 1, 'Cancel connects nothing');
  assert.equal(addressField(document).value, 'root@123.45.67.89');
  await click(buttonNamed(document, 'Connect'));
  await settle();
  assert.equal(dialogTitle(document), 'Stop the app on the server?');
  await click(buttonNamed(document, 'Stop and connect'));
  await settle();
  assert.deepEqual(
    requests.at(-1),
    { attemptId: 'attempt-2', trustHostKey: false, forceRestart: true },
    'the attempt that found the daemon connects again'
  );
  assert.deepEqual(
    calls.filter((call) => call[0] === 'cancel'),
    [['cancel', 'root@123.45.67.89']],
    'dismissing the prompt releases the attempt; confirming does not cancel the attempt it names'
  );
  assert.equal(attempts, 3);
  assert.equal(closed.length, 1);
});

test('Edit address cancels the running attempt and returns to the field; Cancel closes', async (t) => {
  const never = new Promise(() => undefined);
  const { document, calls, closed } = await mountDialog(t, {
    sshConfigHosts: () => Promise.resolve([]),
    sshConnect: () => never,
  });
  await startConnect(document, 'root@123.45.67.89');
  await click(buttonNamed(document, 'Edit address'));
  assert.ok(calls.some((call) => call[0] === 'cancel'));
  assert.equal(addressField(document).value, 'root@123.45.67.89');
  await click(buttonNamed(document, 'Connect'));
  await settle();
  await click(buttonNamed(document, 'Cancel'));
  assert.equal(calls.filter((call) => call[0] === 'cancel').length, 2);
  assert.equal(closed.length, 1);
});

test('a saved server skips the address and connects straight away', async (t) => {
  const { calls, closed } = await mountDialog(
    t,
    {},
    { host: { id: 'h1', name: 'My VPS', target: 'root@vps.example.com' } }
  );
  assert.deepEqual(calls, [
    ['inspect', 'root@vps.example.com'],
    ['connect', 'root@vps.example.com', false],
  ]);
  assert.equal(closed.length, 1);
});

async function mountSavedServers(t) {
  const state = { hosts: [{ ...SAVED, open: true }] };
  const calls = [];
  const panel = await mountPanel(t, {
    sshListHosts: () => Promise.resolve(state.hosts),
    sshOpenHost: (id) => {
      calls.push(['open', id]);
      return Promise.resolve({ ok: true, host: SAVED });
    },
    sshRenameHost: (id, name) => {
      calls.push(['rename', id, name]);
      state.hosts = state.hosts.map((host) => (host.id === id ? { ...host, name } : host));
      return Promise.resolve(state.hosts);
    },
    sshForgetHost: (id) => {
      calls.push(['forget', id]);
      state.hosts = state.hosts.filter((host) => host.id !== id);
      return Promise.resolve({ ok: true, hosts: state.hosts });
    },
  });
  const sshGroup = () =>
    [...panel.document.querySelectorAll('.conn-group')].find((g) =>
      g.querySelector('h4')?.textContent.startsWith('SSH servers')
    );
  const row = () => sshGroup().querySelector('.conn-row');
  const rowButton = (name) => [...row().querySelectorAll('button')].find((b) => b.textContent === name);
  return { ...panel, calls, sshGroup, row, rowButton };
}

test('Settings → Connection: forgetting a server removes only its saved entry and the group', async (t) => {
  const { document, calls, sshGroup, rowButton } = await mountSavedServers(t);
  await click(rowButton('Forget'));
  const confirm = document.querySelector('.mx-dialog-card');
  assert.match(
    confirm.querySelector('.mx-dialog-text').textContent,
    /Only the saved entry for vps is removed\. The server itself is not changed\./
  );
  await click(confirm.querySelector('.mx-button.is-danger'));
  await settle();
  assert.deepEqual(calls.at(-1), ['forget', 'h1']);
  assert.equal(document.querySelector('.mx-dialog-card'), null, 'nothing more is asked or told');
  assert.equal(sshGroup(), undefined);
});

const CHANGED = {
  status: 'changed',
  previous: 'SHA256:old',
  current: 'SHA256:new',
  keyType: 'ED25519',
  host: 'Vps.Example.com',
  removeCommand: 'ssh-keygen -R "vps.example.com"',
  replaceable: true,
};
const NO_CONFIG = { sshConfigHosts: () => Promise.resolve([]) };

test('ssh asks for a passphrase: the question replaces the progress, the answer goes back under the attempt, Cancel answers nothing', async (t) => {
  const never = new Promise(() => undefined);
  const { document, calls, ask } = await mountDialog(t, { ...NO_CONFIG, sshConnect: () => never });
  await startConnect(document);
  assert.match(dialogTitle(document), /^Connecting to /);
  const question = {
    attemptId: 'attempt-1',
    requestId: 'r1',
    kind: 'passphrase',
    prompt: "Enter passphrase for key '/home/u/.ssh/id_ed25519': ",
    retry: false,
    timeoutMs: 120000,
  };
  await act(async () => ask({ ...question, attemptId: 'someone-else', requestId: 'x' }));
  assert.match(dialogTitle(document), /^Connecting to /, 'another attempt’s question is not shown');
  await act(async () => ask(question));
  const dialog = document.querySelector('.mx-dialog-card');
  assert.equal(dialog.querySelector('h2').textContent, 'Key passphrase');
  assert.match(dialog.textContent, /Enter passphrase for key '\/home\/u\/\.ssh\/id_ed25519':/);
  const input = dialog.querySelector('input');
  assert.equal(input.type, 'password');
  await typeInto(input, 'hunter2');
  await click(buttonNamed(document, 'Continue'));
  assert.deepEqual(calls.at(-1), ['reply', 'attempt-1', 'r1', 'hunter2']);
  assert.match(dialogTitle(document), /^Connecting to /);
  await act(async () => ask({ ...question, requestId: 'r2', retry: true }));
  assert.match(dialogText(document), /did not accept it/);
  await click(buttonNamed(document, 'Cancel'));
  assert.deepEqual(calls.at(-1), ['reply', 'attempt-1', 'r2', null]);
  await act(async () => ask({ ...question, requestId: 'r3', kind: 'otp', prompt: 'Verification code: ' }));
  assert.equal(dialogTitle(document), 'Verification code');
  assert.equal(document.querySelector('.mx-dialog-card input').type, 'text');
  await act(async () => ask({ ...question, requestId: 'r3', kind: 'close' }));
  assert.match(dialogTitle(document), /^Connecting to /, 'the timeout in main withdraws the question');
});

test('C5: replacing a changed key needs the server name typed in full, and connects the same attempt with it', async (t) => {
  const { document, requests, calls } = await mountDialog(t, { ...NO_CONFIG, check: CHANGED });
  await startConnect(document);
  const dialog = document.querySelector('.mx-dialog-card');
  assert.match(dialog.textContent, /ssh-keygen -R "vps\.example\.com"/);
  assert.equal(dialog.querySelector('input'), null, 'no way to type until the advanced step is opened');
  await click(buttonNamed(document, 'Advanced · Replace the key'));
  const replace = () => buttonNamed(document, 'Replace key');
  assert.equal(replace().disabled, true);
  await typeInto(document.querySelector('.mx-dialog-card input'), 'vps');
  assert.equal(replace().disabled, true);
  await typeInto(document.querySelector('.mx-dialog-card input'), ' vps.example.com ');
  assert.equal(replace().disabled, false, 'the name is compared without regard to case');
  await click(replace());
  await settle();
  assert.deepEqual(requests.at(-1), { attemptId: 'attempt-1', trustHostKey: false, replaceHostKey: 'vps.example.com' });
  assert.ok(calls.some((call) => call[0] === 'connect'));
});

test('C2: behind a jump host every hop’s fingerprint is listed with the server’s, and the ssh -G summary is shown', async (t) => {
  const { document } = await mountDialog(t, {
    ...NO_CONFIG,
    summary: { hostName: '10.1.0.5', user: 'ops', port: 22, proxyJump: 'bastion.example.com', proxyCommand: false },
    check: {
      status: 'unknown',
      fingerprint: 'SHA256:target',
      keyType: 'ED25519',
      hops: [
        {
          name: 'bastion.example.com',
          role: 'jump',
          status: 'unknown',
          fingerprint: 'SHA256:bastion',
          keyType: 'ED25519',
        },
        { name: 'inner', role: 'target', status: 'trusted' },
      ],
    },
  });
  await startConnect(document, 'inner');
  const dialog = document.querySelector('.mx-dialog-card');
  assert.equal(dialog.querySelector('h2').textContent, 'First time connecting to this server');
  const rows = [...dialog.querySelectorAll('.ssh-hops li')].map((li) => li.textContent);
  assert.equal(rows.length, 2);
  assert.match(rows[0], /Jump host bastion\.example\.com.*SHA256:bastion · ED25519/);
  assert.match(rows[1], /Server inner.*Already trusted/);
  assert.deepEqual(
    [...dialog.querySelectorAll('dl dt')].map((dt) => dt.textContent),
    ['Server', 'User', 'Port', 'Via']
  );
  assert.match(dialog.textContent, /10\.1\.0\.5.*ops.*22.*bastion\.example\.com/);
});

test('a revoked key found before connecting is refused in the same view', async (t) => {
  const { document, calls } = await mountDialog(t, {
    ...NO_CONFIG,
    check: { status: 'revoked', fingerprint: 'SHA256:r', host: 'h' },
  });
  await startConnect(document);
  assert.equal(dialogTitle(document), 'This server’s key is revoked');
  assert.equal(
    calls.some((call) => call[0] === 'connect'),
    false
  );
});

test('a cancelled question returns to the address; a busy daemon of another version is restarted on confirmation', async (t) => {
  let attempts = 0;
  const { document, api, requests } = await mountDialog(t, NO_CONFIG);
  const connect = api.sshConnect;
  api.sshConnect = (request) => {
    attempts += 1;
    if (attempts === 1) return Promise.resolve({ ok: false, failure: { kind: 'cancelled' } });
    if (attempts === 2) return Promise.resolve({ ok: false, failure: { kind: 'daemon-busy', message: 'busy' } });
    return connect(request);
  };
  await startConnect(document);
  assert.equal(addressField(document).value, 'root@vps.example.com', 'back at the address, no error');
  await click(buttonNamed(document, 'Connect'));
  await settle();
  assert.equal(dialogTitle(document), 'Restart the app on the server?');
  assert.deepEqual(footerButtons(document), ['Cancel', 'Restart and connect']);
  await click(buttonNamed(document, 'Restart and connect'));
  await settle();
  assert.deepEqual(requests.at(-1), { attemptId: 'attempt-2', trustHostKey: false, forceRestart: true });
});

/** The Connection page with SSH management calls recorded. */
async function mountPanel(t, extra = {}) {
  const dom = installTestDom(t, DOM);
  const calls = [];
  const questions = new Set();
  const cleanupListeners = new Set();
  const info = {
    relayBrowserUrl: '',
    relayBrowserQrSvg: '',
    relayAppQrSvg: '',
    relayConnectUrl: '',
    clients: [],
    enabled: true,
  };
  const api = {
    getRemoteAccessInfo: () => Promise.resolve(info),
    sshConnect: () => Promise.resolve({ ok: true, host: SAVED }),
    sshListHosts: () => Promise.resolve([SAVED]),
    sshConfigHosts: () => Promise.resolve([]),
    subscribeSshProgress: () => () => undefined,
    subscribeSshAskpass: (listener) => {
      questions.add(listener);
      return () => questions.delete(listener);
    },
    sshAskpassReply: (...args) => {
      calls.push(['reply', ...args]);
      return Promise.resolve();
    },
    subscribeSshCleanupProgress: (listener) => {
      cleanupListeners.add(listener);
      return () => cleanupListeners.delete(listener);
    },
    sshUpdateHostSettings: (id, settings) => {
      calls.push(['settings', id, settings]);
      return Promise.resolve([SAVED]);
    },
    ...extra,
  };
  setCachedConnectionInfo(api, info);
  // biome-ignore lint/correctness/useHookAtTopLevel: useConnectionsCore is a test mock setter, not a React hook
  useConnectionsCore(api);
  t.after(() => updateClaimQueue(() => []));
  await act(async () => dom.root.render(React.createElement(ConnectionPanel, { api })));
  await settle();
  const rowButton = (name) =>
    [...dom.document.querySelectorAll('.conn-group .conn-row button')].find((b) => b.textContent === name);
  return {
    ...dom,
    calls,
    api,
    rowButton,
    ask: (question) =>
      act(async () => {
        for (const listener of questions) listener(question);
      }),
    cleanupProgress: (progress) =>
      act(async () => {
        for (const listener of cleanupListeners) listener(progress);
      }),
  };
}

test('per-server settings: folder, key file and auto-reconnect are saved for the row’s server', async (t) => {
  const { document, calls, rowButton } = await mountPanel(t, {
    sshListHosts: () => Promise.resolve([{ ...SAVED, settings: { remoteCwd: '/srv/app', autoReconnect: false } }]),
  });
  await click(rowButton('Settings'));
  const dialog = document.querySelector('.mx-dialog-card');
  assert.equal(dialog.querySelector('h2').textContent, 'vps settings');
  const [folder, key] = dialog.querySelectorAll('input[type="text"]');
  const reconnect = dialog.querySelector('input[type="checkbox"]');
  assert.equal(reconnect.getAttribute('role'), 'switch', 'auto-reconnect is the shared switch, not a check box');
  assert.equal(reconnect.getAttribute('aria-label'), 'Reconnect automatically when the connection drops');
  assert.equal(folder.value, '/srv/app');
  assert.equal(reconnect.checked, false);
  await typeInto(folder, '~/work');
  await typeInto(key, 'C:\\Users\\김 철수\\.ssh\\id_work');
  await click(reconnect);
  await click(buttonNamed(document, 'Save'));
  await settle();
  assert.deepEqual(calls, [
    [
      'settings',
      'h1',
      {
        remoteCwd: '~/work',
        identityFile: 'C:\\Users\\김 철수\\.ssh\\id_work',
        autoReconnect: true,
        graceMinutes: 30,
        allowedProviders: null,
        modelLogin: 'pc',
      },
    ],
  ]);
  assert.equal(document.querySelector('.mx-dialog-card'), null);
});

test('per-server settings: the models this server can use list the providers enabled on this PC; a restriction is saved as a list', async (t) => {
  const { document, calls, rowButton } = await mountPanel(t, {
    readCapabilities: () =>
      Promise.resolve([
        {
          ok: true,
          value: {
            oauth: [
              { id: 'anthropic', authenticated: true },
              { id: 'google', authenticated: false },
            ],
            api: [{ id: 'openai', authenticated: true }],
          },
        },
      ]),
  });
  await click(rowButton('Settings'));
  await settle();
  const dialog = document.querySelector('.mx-dialog-card');
  const select = () => dialog.querySelector('[role="combobox"][aria-label="Models this server can use"]');
  const menuOptions = () => [
    ...(document.getElementById(select().getAttribute('aria-controls'))?.querySelectorAll('[role="option"]') || []),
  ];
  const chosen = () => menuOptions().map((option) => [option.textContent, option.getAttribute('aria-selected')]);
  assert.equal(select().textContent, 'Every provider enabled on this PC', 'every provider until restricted');
  await click(select());
  assert.equal(
    document.getElementById(select().getAttribute('aria-controls')).getAttribute('aria-multiselectable'),
    'true'
  );
  const labels = chosen().map(([label]) => label);
  assert.equal(labels.length, 3);
  assert.equal(
    labels.some((label) => /google/i.test(label)),
    false,
    'a provider that is not signed in is not offered'
  );
  assert.deepEqual(
    chosen().map(([, selected]) => selected),
    ['true', 'false', 'false']
  );
  await click(menuOptions()[0]);
  assert.equal(select().getAttribute('aria-expanded'), 'true', 'a multi-select menu stays open');
  assert.deepEqual(
    chosen().map(([, selected]) => selected),
    ['false', 'false', 'false'],
    'unchecking every provider leaves the restriction, as before'
  );
  assert.equal(select().textContent, 'None');
  await click(menuOptions()[1]);
  await click(menuOptions()[2]);
  assert.equal(select().textContent, `${labels[1]} and 1 more`);
  await click(menuOptions()[2]);
  assert.equal(select().textContent, labels[1]);
  await act(async () =>
    menuOptions()[0].dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
  );
  assert.equal(select().getAttribute('aria-expanded'), 'false', 'the first Escape closes only the menu');
  assert.ok(document.querySelector('.mx-dialog-card'), 'the dialog stays open');
  await click(buttonNamed(document, 'Save'));
  await settle();
  const [, , saved] = calls[0];
  assert.equal(Array.isArray(saved.allowedProviders), true);
  assert.equal(saved.allowedProviders.length, 1);
});

test('per-server settings: a refused value is shown and keeps the dialog open', async (t) => {
  const { document, rowButton } = await mountPanel(t, {
    sshUpdateHostSettings: () =>
      Promise.reject(new Error('The server folder must be an absolute server path or start with ~.')),
  });
  await click(rowButton('Settings'));
  await click(buttonNamed(document, 'Save'));
  await settle();
  assert.match(document.querySelector('.mx-dialog-card [role="alert"]').textContent, /absolute server path/);
});

test('cleanup: confirm with the work-history checkbox, progress, the result and optionally forgetting the entry', async (t) => {
  const done = Promise.withResolvers();
  const { document, calls, rowButton, ask, cleanupProgress } = await mountPanel(t, {
    sshCleanupHost: (id, request) => {
      calls.push(['cleanup', id, request]);
      return done.promise;
    },
  });
  await click(rowButton('Clean up the server…'));
  const dialog = document.querySelector('.mx-dialog-card');
  assert.equal(dialog.getAttribute('role'), 'alertdialog');
  assert.equal(dialog.querySelector('h2').textContent, 'Clean up vps');
  const [history, forget] = dialog.querySelectorAll('input[type="checkbox"]');
  assert.equal(history.parentElement.textContent, 'Delete the work history too');
  assert.equal(history.checked, false, 'the work history stays unless asked');
  await click(history);
  await click(forget);
  await click(dialog.querySelector('.mx-button.is-danger'));
  assert.equal(dialogTitle(document), 'Cleaning up vps');
  const [, id, request] = calls.find((call) => call[0] === 'cleanup');
  assert.equal(id, 'h1');
  assert.deepEqual(
    { ...request, operationId: typeof request.operationId },
    { operationId: 'string', removeUserData: true, forget: true }
  );
  const states = () => [...document.querySelectorAll('.conn-steps li')].map((li) => li.dataset.state);
  assert.deepEqual(states(), ['now', 'wait', 'wait']);
  await cleanupProgress({ operationId: 'another-operation', phase: 'remove' });
  assert.deepEqual(states(), ['now', 'wait', 'wait'], 'another run’s progress is not shown');
  await cleanupProgress({ operationId: request.operationId, phase: 'stop' });
  assert.deepEqual(states(), ['done', 'now', 'wait']);
  // A login question during the cleanup is asked in this dialog under the operation id.
  await ask({
    attemptId: request.operationId,
    requestId: 'q1',
    kind: 'password',
    prompt: "root@vps's password: ",
    retry: false,
    timeoutMs: 120000,
  });
  assert.equal(dialogTitle(document), 'Server password');
  await typeInto(document.querySelector('.mx-dialog-card input'), 'pw');
  await click(buttonNamed(document, 'Continue'));
  assert.deepEqual(calls.at(-1), ['reply', request.operationId, 'q1', 'pw']);
  await act(async () =>
    done.resolve({
      ok: true,
      hosts: [],
      detail: 'Removed 12 files',
      forget: { ok: true },
    })
  );
  await settle();
  assert.equal(dialogTitle(document), 'Cleaned up vps');
  assert.match(dialogText(document), /Removed 12 files/);
  assert.match(dialogText(document), /The server was removed from the list\./);
  await click(buttonNamed(document, 'Close'));
  assert.equal(document.querySelector('.mx-dialog-card'), null);
});

test('cleanup: a server cleaned remotely whose local forget failed says so and stays in the list to retry', async (t) => {
  const { document, rowButton } = await mountPanel(t, {
    sshCleanupHost: () =>
      Promise.resolve({ ok: true, hosts: [], forget: { ok: false, error: 'The host-key file could not be read.' } }),
  });
  await click(rowButton('Clean up the server…'));
  const [, forget] = document.querySelectorAll('.mx-dialog-card input[type="checkbox"]');
  await click(forget);
  await click(document.querySelector('.mx-dialog-card .mx-button.is-danger'));
  await settle();
  const text = dialogText(document);
  assert.match(
    text,
    /The server was cleaned up, but it could not be removed from this PC’s list\. Click Forget to try again\./
  );
  assert.match(text, /The host-key file could not be read\./);
  assert.doesNotMatch(text, /removed from the list/);
});

test('cleanup: Cancel changes nothing; a failure shows its view and Try again repeats the cleanup', async (t) => {
  let runs = 0;
  const { document, calls, rowButton } = await mountPanel(t, {
    sshCleanupHost: () => {
      runs += 1;
      return Promise.resolve({ ok: false, failure: { kind: 'install-locked' } });
    },
  });
  await click(rowButton('Clean up the server…'));
  await click(buttonNamed(document, 'Cancel'));
  await settle();
  assert.equal(document.querySelector('.mx-dialog-card'), null);
  assert.equal(runs, 0);
  await click(rowButton('Clean up the server…'));
  await click(document.querySelector('.mx-dialog-card .mx-button.is-danger'));
  await settle();
  assert.equal(dialogTitle(document), 'Another installation is running');
  await click(buttonNamed(document, 'Try again'));
  await settle();
  assert.equal(runs, 2);
  assert.equal(calls.length, 0);
});

test('C5: a key in the user’s own known_hosts is only explained with its command; there is no replace step', async (t) => {
  const { document } = await mountDialog(t, { ...NO_CONFIG, check: { ...CHANGED, replaceable: false } });
  await startConnect(document);
  assert.match(dialogText(document), /ssh-keygen -R "vps\.example\.com"/);
  assert.equal(buttonNamed(document, 'Advanced · Replace the key'), undefined);
});

test('C2: a hop that is read only after the earlier one is trusted says so; confirming it checks the next server again', async (t) => {
  const hops = [
    { name: 'bastion', role: 'jump', status: 'unknown', fingerprint: 'SHA256:bastion', keyType: 'ED25519' },
    { name: 'inner', role: 'target', status: 'pending' },
  ];
  const second = {
    status: 'unknown',
    fingerprint: 'SHA256:inner',
    keyType: 'ED25519',
    hops: [
      { ...hops[0], status: 'trusted' },
      { name: 'inner', role: 'target', status: 'unknown', fingerprint: 'SHA256:inner', keyType: 'ED25519' },
    ],
  };
  const checks = [{ status: 'unknown', fingerprint: 'SHA256:bastion', keyType: 'ED25519', hops }, second];
  let connects = 0;
  const { document, calls } = await mountDialog(t, {
    ...NO_CONFIG,
    sshInspectHostKey: (target) => {
      calls.push(['inspect', target]);
      return Promise.resolve({ attemptId: `a-${calls.length}`, check: checks.shift() });
    },
    sshConnect: () =>
      Promise.resolve(
        connects++ === 0
          ? { ok: false, failure: { kind: 'host-key-next' } }
          : { ok: true, host: { ...SAVED, target: 'inner', open: true } }
      ),
  });
  await startConnect(document, 'inner');
  assert.match(dialogText(document), /Checked after the previous server is trusted/);
  assert.match(dialogText(document), /SHA256:bastion/);
  await click(buttonNamed(document, 'Connect'));
  await settle();
  assert.deepEqual(
    calls.filter((call) => call[0] === 'inspect'),
    [
      ['inspect', 'inner'],
      ['inspect', 'inner'],
    ],
    'the same address is checked again'
  );
  assert.match(dialogText(document), /SHA256:inner/, 'the next server’s fingerprint is asked about');
  await click(buttonNamed(document, 'Connect'));
  await settle();
  assert.equal(connects, 2);
});

test('a server’s own request is shown under the host it comes from and is not treated as a password', async (t) => {
  const never = new Promise(() => undefined);
  const { document, ask } = await mountDialog(t, { ...NO_CONFIG, sshConnect: () => never });
  await startConnect(document);
  await act(async () =>
    ask({
      attemptId: 'attempt-1',
      requestId: 'r1',
      kind: 'other',
      host: 'gate.example.com',
      prompt: 'Approve on your phone: ',
      retry: false,
      timeoutMs: 120000,
    })
  );
  const dialog = document.querySelector('.mx-dialog-card');
  assert.equal(dialog.querySelector('h2').textContent, 'Server request');
  const notes = [...dialog.querySelectorAll('.conn-note')].map((note) => note.textContent);
  assert.deepEqual(notes.slice(0, 2), ['Request from gate.example.com:', 'Approve on your phone:']);
  await act(async () =>
    ask({
      attemptId: 'attempt-1',
      requestId: 'r2',
      kind: 'passphrase',
      host: 'gate.example.com',
      prompt: "Enter passphrase for key 'k': ",
      retry: false,
      timeoutMs: 120000,
    })
  );
  assert.equal(dialogText(document).includes('Request from'), false, 'the line is only for text the server supplies');
});

test('port forwards that Mixdog could not set aside are listed once, with Continue and Cancel; accepting is sent with the connection', async (t) => {
  const forwards = ['local [127.0.0.1]:8080 [127.0.0.1]:80'];
  const { document, requests, calls, closed } = await mountDialog(t, {
    ...NO_CONFIG,
    summary: { hostName: '10.0.0.1', user: null, port: 22, proxyJump: null, proxyCommand: false, forwards },
  });
  await startConnect(document, 'root@10.0.0.1');
  assert.equal(dialogTitle(document), 'Port forwards in your ssh config');
  assert.match(dialogText(document), /local \[127\.0\.0\.1\]:8080/);
  assert.deepEqual(footerButtons(document), ['Cancel', 'Continue']);
  assert.deepEqual(
    calls.filter((call) => call[0] === 'connect'),
    [],
    'nothing connects before the answer'
  );
  await click(buttonNamed(document, 'Continue'));
  await settle();
  assert.equal(requests.at(-1).acceptForwards, true);
  assert.equal(closed.length, 1);
});

test('Cancel on the forwards notice connects nothing and releases the attempt', async (t) => {
  const { document, calls, closed } = await mountDialog(t, {
    ...NO_CONFIG,
    summary: {
      hostName: '10.0.0.1',
      user: null,
      port: 22,
      proxyJump: null,
      proxyCommand: false,
      forwards: ['dynamic [127.0.0.1]:1080'],
    },
  });
  await startConnect(document, 'root@10.0.0.1');
  await click(buttonNamed(document, 'Cancel'));
  assert.deepEqual(
    calls.filter((call) => call[0] === 'connect'),
    []
  );
  assert.ok(calls.some((call) => call[0] === 'cancel'));
  assert.equal(closed.length, 1);
});

/** A clipboard that records what is written. */
function stubClipboard(t) {
  const written = [];
  const original = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
  Object.defineProperty(globalThis, 'navigator', {
    configurable: true,
    value: { clipboard: { writeText: async (value) => written.push(value) } },
  });
  t.after(() => (original ? Object.defineProperty(globalThis, 'navigator', original) : delete globalThis.navigator));
  return written;
}

test('a failed connection offers "View log": the connection log, Copy and Copy diagnostics (redacted text), and the server log on request', async (t) => {
  const written = stubClipboard(t);
  const refs = [];
  const { document } = await mountDialog(t, {
    ...NO_CONFIG,
    sshConnect: () => Promise.resolve({ ok: false, failure: { kind: 'failed', message: 'boom' } }),
    sshDiagnosticsLog: (ref) => {
      refs.push(['log', ref]);
      return Promise.resolve({
        lines: ['12:00:00.001 ssh    ssh.exe -T -- root@vps.example.com true', '12:00:00.200 stderr refused'],
        copyText: '12:00:00.001 ssh    ssh.exe -T -- <server> true',
      });
    },
    sshDiagnosticsCopy: (ref) => {
      refs.push(['copy', ref]);
      return Promise.resolve('Mixdog SSH diagnostics\nHostName <server>');
    },
    sshServerLog: (ref) => {
      refs.push(['server', ref]);
      return Promise.resolve({ ok: true, text: 'daemon started', copyText: 'daemon started' });
    },
  });
  await startConnect(document);
  assert.deepEqual(footerButtons(document), ['Edit address', 'View log', 'Close', 'Try again']);
  await click(buttonNamed(document, 'View log'));
  await settle();
  assert.equal(dialogTitle(document), 'Connection log');
  assert.deepEqual(refs[0], ['log', 'root@vps.example.com']);
  const log = document.querySelector('pre.ssh-log');
  assert.match(log.textContent, /root@vps\.example\.com true\n12:00:00\.200 stderr refused/);
  await click(buttonNamed(document, 'Copy'));
  await click(buttonNamed(document, 'Copy diagnostics'));
  await settle();
  assert.deepEqual(
    written,
    ['12:00:00.001 ssh    ssh.exe -T -- <server> true', 'Mixdog SSH diagnostics\nHostName <server>'],
    'only the redacted text reaches the clipboard'
  );
  assert.match(dialogText(document), /replaced by <server>/);
  await click(buttonNamed(document, 'Fetch server log'));
  await settle();
  assert.equal(dialogTitle(document), 'Server log');
  assert.equal(document.querySelector('pre.ssh-log').textContent, 'daemon started');
  assert.deepEqual(refs.at(-1), ['server', 'root@vps.example.com']);
  await click(buttonNamed(document, 'Close'));
  assert.equal(dialogTitle(document), 'Couldn’t connect', 'closing the log returns to the failure');
});

test('the log dialog says copies hide the server address and user name, while the shown log is the user’s own unredacted text', async (t) => {
  stubClipboard(t);
  const { document } = await mountDialog(t, {
    ...NO_CONFIG,
    sshConnect: () => Promise.resolve({ ok: false, failure: { kind: 'failed', message: 'boom' } }),
    sshDiagnosticsLog: () => Promise.resolve({ lines: ['ssh root@vps.example.com'], copyText: 'ssh <server>' }),
  });
  await startConnect(document);
  await click(buttonNamed(document, 'View log'));
  await settle();
  assert.match(
    dialogText(document),
    /Server addresses and user names are hidden when you copy\. Check the content before sharing\./
  );
  assert.equal(document.querySelector('pre.ssh-log').textContent, 'ssh root@vps.example.com');
});
