// The Storage page's connection on the phone (remote-protocol-storage.ts): its requests, and what the core tells everyone.
import assert from 'node:assert/strict';
import test from 'node:test';
import { adapter } from './remote-protocol-storage.ts';
import { storageLink } from './storage-link.ts';

function phone() {
  const sent = [];
  const clients = [];
  let follow;
  const client = () => {
    const listeners = new Set();
    return {
      status: { state: 'connecting' },
      call: async (method, params) => {
        sent.push([method, params]);
        return { method };
      },
      on: (listener) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
      emit: (event) => {
        for (const listener of [...listeners]) listener(event);
      },
    };
  };
  const host = {
    client: () => clients.at(-1),
    ctx: { call: (name, args) => adapter.calls[name](args, host) },
    onClient: (next) => {
      follow = next;
      return () => {};
    },
  };
  return {
    sent,
    host,
    connect() {
      clients.push(client());
      follow(clients.at(-1));
      return clients.at(-1);
    },
  };
}

test('the storage requests go to the core as they are, and a refusal comes back as the phone words it', async () => {
  const { sent, host, connect } = phone();
  adapter.install(host);
  const client = connect();
  await storageLink().call('storage/listStorageItems', { query: { kind: 'media', limit: 100 } });
  await storageLink().call('storage/cleanStorage', { input: { ids: ['a'] } });
  await storageLink().call('storage/cancelStorageClean', { runId: 'run-1' });
  assert.deepEqual(sent, [
    ['storage/listStorageItems', { query: { kind: 'media', limit: 100 } }],
    ['storage/cleanStorage', { input: { ids: ['a'] } }],
    ['storage/cancelStorageClean', { runId: 'run-1' }],
  ]);
  client.call = async () => Promise.reject(Object.assign(new Error('no'), { code: -1 }));
  await assert.rejects(storageLink().call('storage/getStorageSummary', {}), /no/);
});

test('the phone hears the deletion of the connected core, and learns that a connection came back', () => {
  const { host, connect } = phone();
  const uninstall = adapter.install(host);
  const heard = [];
  const offAnnounced = storageLink().onAnnounced(({ method }) => heard.push(method));
  storageLink().onReconnected(() => heard.push('back'));
  const first = connect();
  const told = (method) => ({ type: 'notification', notification: { method, params: {} } });
  first.emit(told('storage/clean/updated'));
  first.emit(told('storage/summary/updated'));
  first.emit(told('thread/updated'));
  first.status.state = 'ready';
  first.emit({ type: 'status' });
  assert.deepEqual(heard, ['back', 'storage/clean/updated', 'storage/summary/updated', 'back']);

  heard.length = 0;
  const second = connect();
  first.emit(told('storage/clean/updated'));
  assert.deepEqual(heard, ['back'], 'the client left behind is no longer heard');
  offAnnounced();
  second.emit(told('storage/clean/updated'));
  uninstall();
  second.status.state = 'ready';
  second.emit({ type: 'status' });
  assert.deepEqual(heard, ['back']);
});
