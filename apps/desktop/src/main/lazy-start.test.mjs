import assert from 'node:assert/strict';
import test from 'node:test';

import { createComputerStart, createLoginPopupStart, createVisualizeIpcProxy } from './lazy-start.ts';

test('kept versions restore discovery, while a command starts the host and a renderer reload hydrates it', async () => {
  const events = [];
  const loading = Promise.withResolvers();
  let started = false;
  const ipc = createVisualizeIpcProxy({
    hasVersions: () => true,
    startBridge: async () => events.push('bridge'),
    started: () => started,
    ensure: () => {
      started = true;
      return loading.promise;
    },
  });
  const read = async () => {
    await ipc.hydrateShown();
    return ipc.snapshot();
  };
  assert.deepEqual(await read(), []);
  assert.deepEqual(events, ['bridge']);
  assert.equal(started, false);
  const opening = ipc.command({ action: 'activate', sessionId: 's', tabId: 't' });
  const reloading = read();
  loading.resolve({
    command: async ({ tabId }) => events.push(`open ${tabId}`),
    hydrateShown: async () => events.push('hydrate'),
    snapshot: () => [{ sessionId: 's', active: 't' }],
  });
  await opening;
  assert.deepEqual(await reloading, [{ sessionId: 's', active: 't' }]);
  assert.deepEqual(events, ['bridge', 'open t', 'hydrate']);
});

function computerRig({ failFirstCreate = false } = {}) {
  const events = [];
  const hosts = [];
  const bridges = [];
  let creates = 0;
  let release;
  const loaded = new Promise((resolve) => {
    release = resolve;
  });
  const start = createComputerStart({
    load: () => loaded,
    closing: () => false,
    createBridge: () => {
      const bridge = {
        startBridge: () => events.push('bridge start'),
        stopBridge: async () => {
          events.push('bridge stop');
        },
      };
      bridges.push(bridge);
      return bridge;
    },
    createHost: () => {
      creates += 1;
      if (failFirstCreate && creates === 1) throw new Error('host failed');
      const host = { setBridgeEnabled: (enabled) => events.push(`host bridge ${enabled}`) };
      hosts.push(host);
      return host;
    },
    onBridgeStopFailed: (error) => events.push(`stop failed ${error}`),
  });
  return { start, events, hosts, bridges, load: () => release({}) };
}

test('with Computer Use off a command gets no host and nothing starts', async () => {
  const { start, hosts, bridges, load } = computerRig();
  load();
  assert.equal(await start.forCommand(), null);
  assert.equal(hosts.length, 0);
  assert.equal(bridges.length, 0);
});

test('two first commands with Computer Use on share one host and one started bridge', async () => {
  const { start, events, hosts, bridges, load } = computerRig();
  start.setEnabled(true);
  const first = start.forCommand();
  const second = start.forCommand();
  load();
  const [a, b] = await Promise.all([first, second]);
  assert.equal(hosts.length, 1);
  assert.equal(a, hosts[0]);
  assert.equal(b, hosts[0]);
  assert.equal(bridges.length, 1);
  assert.deepEqual(
    events.filter((event) => event === 'bridge start'),
    ['bridge start']
  );
});

test('a first start that throws fails that command and the next one starts', async () => {
  const { start, hosts, load } = computerRig({ failFirstCreate: true });
  start.setEnabled(true);
  load();
  await assert.rejects(start.forCommand(), /host failed/);
  const host = await start.forCommand();
  assert.equal(host, hosts[0]);
  assert.equal(hosts.length, 1);
});

test('turning Computer Use off and on after the start stops the bridge and starts it again', async () => {
  const { start, events, load } = computerRig();
  start.setEnabled(true);
  load();
  await start.forCommand();
  events.length = 0;
  start.setEnabled(false);
  assert.equal(await start.forCommand(), null, 'no command is served while off');
  start.setEnabled(true);
  assert.deepEqual(events, ['bridge stop', 'host bridge false', 'bridge start', 'host bridge true']);
});

test('the sign-in popup starts the browser host before it opens', async () => {
  const events = [];
  const login = createLoginPopupStart({
    startHost: async () => {
      await Promise.resolve();
      events.push('host started');
    },
    createPopup: async () => {
      events.push('popup created');
      return { open: () => events.push('popup open') };
    },
    onHostFailed: (error) => events.push(`host failed ${error.message}`),
  });
  (await login.ensure()).open();
  assert.deepEqual(events, ['host started', 'popup created', 'popup open']);
  // Later session updates reach the popup that exists: they do not start the host again.
  (await login.ensure()).open();
  assert.deepEqual(events, ['host started', 'popup created', 'popup open', 'popup open']);
});

test('the sign-in popup still opens when the browser host cannot start', async () => {
  const events = [];
  const login = createLoginPopupStart({
    startHost: async () => {
      throw new Error('The in-app browser is not open.');
    },
    createPopup: async () => ({ open: () => events.push('popup open') }),
    onHostFailed: (error) => events.push(`host failed: ${error.message}`),
  });
  (await login.ensure()).open();
  assert.deepEqual(events, ['host failed: The in-app browser is not open.', 'popup open']);
});
