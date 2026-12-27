import assert from 'node:assert/strict';
import test from 'node:test';

import { createComputerStart } from './lazy-start.ts';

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
