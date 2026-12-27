import assert from 'node:assert/strict';
import test from 'node:test';

import { createServerWindowRecord, createServerWindows } from './server-window-record.ts';

const fakeCore = (answers = {}) => {
  const calls = [];
  return {
    calls,
    call: async (method, params) => {
      calls.push([method, params]);
      const answer = answers[method];
      if (answer instanceof Error) throw answer;
      return answer;
    },
  };
};

test('an endpoint answer without a url or token is an error, not a dial', async () => {
  const record = createServerWindowRecord(
    { id: 'srv', kind: 'ssh', name: 'Box' },
    fakeCore({ 'connections/endpoint': { url: '', token: 't' } })
  );
  await assert.rejects(record.endpoint(), /no endpoint/);
});

function windowsFixture(options = {}) {
  const core = fakeCore({
    'connections/endpoint': options.remoteEndpoint ?? {
      url: 'ws://server/',
      token: 'server-token',
      serverInstanceId: 'i',
    },
  });
  const shown = [];
  const windows = createServerWindows({
    core,
    showWindow: async (record) => {
      shown.push(record.id);
      if (options.fail) throw new Error('no window');
    },
    localEndpoint: async () => ({ url: 'ws://local/', token: 'local-token' }),
  });
  return { windows, shown, core };
}

test('host/window/open makes one record per server and shows its window each time', async () => {
  const { windows, shown } = windowsFixture();
  assert.equal(await windows.open({ connectionId: 'srv', kind: 'ssh', name: 'Box' }), true);
  const first = windows.get('srv');
  assert.ok(first);
  assert.equal(await windows.open({ connectionId: 'srv', kind: 'ssh', name: 'Box' }), true);
  assert.equal(windows.get('srv'), first);
  assert.deepEqual(shown, ['srv', 'srv']);
  windows.release('srv');
  assert.equal(windows.get('srv'), undefined);
});

test('a reloading server window can reach the PC for Retry even when its server endpoint is down', async () => {
  const { windows, core } = windowsFixture({ remoteEndpoint: new Error('Server is disconnected') });
  await windows.open({ connectionId: 'srv', kind: 'ssh', name: 'Box' });
  await assert.rejects(windows.endpointFor('srv', 'primary'), /disconnected/);
  const pc = await windows.endpointFor('srv', 'pc');
  assert.equal(pc.url, 'ws://local/');
  assert.equal(pc.role, 'server:srv');
  assert.deepEqual(core.calls, [['connections/endpoint', { connectionId: 'srv' }]]);
});
