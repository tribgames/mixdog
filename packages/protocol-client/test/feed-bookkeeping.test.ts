// What the client keeps per feed (fold chains, last-event marks, the window a snapshot will fold) ends with the feed or the client.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { connect } from '../src/client.ts';
import { MockNetwork } from '../src/mock.ts';
import { sessionReducer } from '../src/session-state.ts';
import type { SessionFold } from '../src/session-state.ts';

const options = JSON.parse(readFileSync(new URL('../conformance/options.json', import.meta.url), 'utf8'));
const tick = () => new Promise<void>((r) => setImmediate(r));
const thread = {
  id: 'lead',
  preview: '',
  title: '',
  updatedAt: 1,
  messageCount: 0,
  cwd: '/w',
  classification: {},
  projectPath: null,
};
type Held = {
  feedChains: Map<string, unknown>;
  threadLastEvent: Map<string, number>;
  tokenWindow: Map<number, unknown>;
};

async function rig() {
  const net = new MockNetwork();
  const connecting = connect<SessionFold>({
    target: { id: 'local' },
    connector: net,
    clientInfo: options.clientInfo,
    capabilities: options.capabilities,
    threadReducer: sessionReducer,
    clock: { sleep: () => Promise.resolve() },
    turn: { now: () => 0 },
    random: () => 0,
  });
  const conn = await net.accept();
  const init = JSON.parse(await conn.nextSent());
  conn.serverSend({ id: init.id, result: { ...options.initializeResult, serverInstanceId: 's1' } });
  await conn.nextSent();
  const client = await connecting;
  const held = client as unknown as Held;
  const resume = async (id = 'lead') => {
    const resumed = client.resumeThread(id, { lastItems: 50 });
    const req = JSON.parse(await conn.nextSent());
    conn.serverSend({
      id: req.id,
      result: { thread: { ...thread, id }, subscription: { id: 'sub', mode: 'snapshot', epoch: 'e1', startSeq: 1 } },
    });
    await resumed;
  };
  const snapshot = async () => {
    conn.serverSend({
      method: 'thread/snapshot',
      params: { thread, items: [], state: {}, hasOlder: false },
      feed: { id: 'lead', epoch: 'e1', seq: 0 },
    });
    for (let i = 0; i < 5; i++) await tick();
  };
  const unsubscribe = async () => {
    const gone = client.unsubscribeThread('lead');
    conn.serverSend({ id: JSON.parse(await conn.nextSent()).id, result: {} });
    await gone;
  };
  return { client, held, conn, resume, snapshot, unsubscribe };
}

test('a mutation refused for a full window retries at the next event of its thread, though the thread was unsubscribed meanwhile', async (t) => {
  const { conn, resume, snapshot, unsubscribe, client, held } = await rig();
  await resume();
  await snapshot();
  // No request timeout can pass here: only the event brings the retry.
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const call = client.call('turn/start', { threadId: 'lead' } as never);
  const first = JSON.parse(await conn.nextSent());
  conn.serverSend({
    id: first.id,
    error: { code: -32001, message: 'full', data: { reason: 'windowFull', threadId: 'lead' } },
  });
  await tick();
  await unsubscribe();
  // An event of the thread already on its way when it was let go is what the refused request waits for.
  conn.serverSend({ method: 'thread/runtime/updated', params: {}, feed: { id: 'lead', epoch: 'e1', seq: 5 } });
  const retried = JSON.parse(await conn.nextSent());
  assert.equal(retried.method, 'turn/start', 'retried at once, not after a request timeout');
  conn.serverSend({ id: retried.id, result: {} });
  await call;
  assert.equal(held.threadLastEvent.has('lead'), false, 'the mark goes when the last request for the thread settles');
  await client.close();
});
