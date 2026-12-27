import assert from 'node:assert/strict';
import test from 'node:test';
import type { ClientEvent, ConnectionStatus, Json } from '../../../packages/protocol-client/src/index.ts';
import { createScreenReporter, type ScreenSource } from './screen-reporter.ts';

const READY = { state: 'ready' } as unknown as ConnectionStatus;
const RECONNECTING = { state: 'reconnecting' } as unknown as ConnectionStatus;

function rig() {
  const sent: Array<{ method: string; params: Json }> = [];
  const listeners = new Set<(event: ClientEvent) => void>();
  const client = {
    status: READY,
    notify(method: string, params: Json) {
      if (client.status.state !== 'ready') throw new Error('connectionLost');
      sent.push({ method, params });
    },
    on(listener: (event: ClientEvent) => void) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
  const state = { active: true, threads: ['t1'] as string[], browserId: 'b1' as string | undefined };
  const source: ScreenSource = {
    active: () => state.active,
    threads: () => state.threads,
    browserId: () => state.browserId,
  };
  const status = (next: ConnectionStatus) => {
    client.status = next;
    for (const listener of [...listeners]) listener({ type: 'status', status: next });
  };
  return { sent, client, state, source, status };
}

test('a hidden page or a backgrounded app sends the empty set', () => {
  const { sent, client, state, source } = rig();
  const reporter = createScreenReporter(client, source);
  reporter.synced();
  state.active = false;
  reporter.refresh();
  assert.deepEqual(sent.at(-1)?.params, { sessionIds: [], browserId: 'b1', foreground: false });
  state.active = true;
  reporter.refresh();
  assert.deepEqual(sent.at(-1)?.params, { sessionIds: ['t1'], browserId: 'b1', foreground: true });
});

test('every new connection sends the set again once it has synced, and nothing is sent before or while not ready', () => {
  const { sent, client, state, source, status } = rig();
  const reporter = createScreenReporter(client, source);
  reporter.synced();
  status(RECONNECTING);
  state.threads = ['t9'];
  reporter.refresh();
  assert.equal(sent.length, 1, 'no send while the connection is down');
  status(READY);
  assert.equal(sent.length, 1, 'a ready connection that has not synced states nothing');
  reporter.refresh();
  assert.equal(sent.length, 1);
  reporter.synced();
  assert.deepEqual(sent.at(-1)?.params, { sessionIds: ['t9'], browserId: 'b1', foreground: true });
  status(RECONNECTING);
  status(READY);
  reporter.synced();
  assert.equal(sent.length, 3, 'the same set is sent again on the next connection');
});
