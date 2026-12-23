// A section's change as rows: folded on the value held, and never on another one. The cases are the core's own (section.rs).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { type TestContext, test } from 'node:test';
import type { StoreChange } from '../src/api.ts';
import { connect } from '../src/client.ts';
import { MockNetwork } from '../src/mock.ts';

const read = (name: string) =>
  JSON.parse(readFileSync(new URL(`../conformance/${name}.json`, import.meta.url), 'utf8'));
const options = read('options');
const shared: { cases: Array<{ name: string; before: unknown[]; after: unknown[]; patch: { base: number } }> } =
  read('section-patches');

type Conn = Awaited<ReturnType<MockNetwork['accept']>>;
interface Sent {
  id?: number;
  method: string;
  params: Record<string, unknown>;
}

/** The feed's next frames, in order. */
class Feed {
  seq: number;
  readonly conn: Conn;
  constructor(conn: Conn, seq: number) {
    this.conn = conn;
    this.seq = seq;
  }
  /** Positioned at `seq`: what it stands for is all before it. */
  snapshot(sections: unknown[]): void {
    this.conn.serverSend({ method: 'app/snapshot', params: { sections }, feed: this.stamp(this.seq) });
  }
  update(fields: Record<string, unknown>): void {
    this.seq += 1;
    this.conn.serverSend({
      method: 'agent/pool/updated',
      params: { section: 'agentPool', ...fields },
      feed: this.stamp(this.seq),
    });
  }
  private stamp(seq: number) {
    return { id: 'app', epoch: 'ae', seq };
  }
}

const settle = async () => {
  for (let i = 0; i < 20; i++) await new Promise<void>((done) => setImmediate(done));
};
const next = async (conn: Conn): Promise<Sent> => JSON.parse(await conn.nextSent());
const reply = (conn: Conn, id: number | undefined, mode: 'snapshot' | 'replay', startSeq: number, name: string) =>
  conn.serverSend({ id, result: { subscription: { id: name, mode, epoch: 'ae', startSeq } } });

async function initialize(conn: Conn): Promise<void> {
  conn.serverSend({ id: (await next(conn)).id, result: { ...options.initializeResult, serverInstanceId: 's1' } });
  assert.equal((await next(conn)).method, 'initialized');
}

async function setup(t: TestContext) {
  const net = new MockNetwork();
  const diagnostics: Array<[string, Record<string, unknown>]> = [];
  const connecting = connect({
    target: { id: 'local' },
    connector: net,
    clientInfo: options.clientInfo,
    capabilities: { ...options.capabilities, sectionPatches: true },
    clock: { sleep: () => Promise.resolve() },
    turn: { now: () => 0 },
    random: () => 0,
    onDiagnostic: (event, fields) => diagnostics.push([event, fields]),
  });
  const conn = await net.accept();
  await initialize(conn);
  const client = await connecting;
  t.after(() => client.close());
  const subscribed = client.subscribeApp();
  reply(conn, (await next(conn)).id, 'snapshot', 1, 'as');
  await subscribed;
  const changes: StoreChange[] = [];
  client.store.subscribe((change) => changes.push(change));
  /** The requests sent since the last look. */
  const asked = async (): Promise<Sent[]> => {
    await settle();
    return conn.sent.splice(0).map((text) => JSON.parse(text));
  };
  const refetches = () => diagnostics.filter(([event]) => event === 'link-section-refetch').map(([, fields]) => fields);
  return { net, conn, client, changes, asked, refetches, feed: new Feed(conn, 0) };
}

type Client = Awaited<ReturnType<typeof setup>>['client'];
const pool = (client: Client) => client.store.section('agentPool')?.value as Array<Record<string, unknown>>;
const rows = (n: number) => ['a', 'b'].map((sessionId) => ({ sessionId, n }));

for (const { name, before, after, patch } of shared.cases) {
  test(`the shared case folds as the core made it: ${name}`, async (t) => {
    const { client, feed, refetches } = await setup(t);
    feed.snapshot([{ section: 'agentPool', revision: 7, value: before }]);
    await settle();
    feed.update({ revision: 8, patch: { ...patch, base: 7 } });
    await settle();
    assert.deepEqual(pool(client), after);
    assert.equal(client.store.section('agentPool')?.revision, 8);
    assert.deepEqual(refetches(), []);
  });
}

test('a row the patch does not change is the same object, and the list held before is left as it was', async (t) => {
  const { client, feed, changes } = await setup(t);
  feed.snapshot([{ section: 'agentPool', revision: 1, value: rows(1) }]);
  await settle();
  const before = pool(client);
  changes.length = 0;
  feed.update({ revision: 2, patch: { base: 1, order: [1, 0], rows: [{ at: 1, set: { n: 2 } }] } });
  await settle();
  const after = pool(client);
  assert.deepEqual(after, [
    { sessionId: 'b', n: 1 },
    { sessionId: 'a', n: 2 },
  ]);
  assert.equal(after[0], before[1]);
  assert.deepEqual(before, rows(1));
  assert.deepEqual(changes, [{ type: 'section', section: 'agentPool', key: null }]);
});

test('a core that sends every value whole is folded as before, and a patch follows on a whole value', async (t) => {
  const { client, feed, refetches } = await setup(t);
  feed.snapshot([]);
  feed.update({ revision: 1, value: rows(1) });
  feed.update({ revision: 2, value: rows(2) });
  await settle();
  assert.deepEqual(pool(client), rows(2));
  feed.update({ revision: 3, patch: { base: 2, rows: [{ at: 0, set: { n: 3 } }] } });
  feed.update({ revision: 4, removed: true });
  await settle();
  assert.equal(client.store.section('agentPool'), undefined);
  assert.deepEqual(refetches(), []);
});

const unusable: Array<[string, Record<string, unknown> | null, Record<string, unknown>]> = [
  ['made of a later value', { revision: 1, value: rows(1) }, { base: 2, rows: [{ at: 0, set: { n: 9 } }] }],
  ['made of an earlier value', { revision: 1, value: rows(1) }, { base: 0, rows: [{ at: 0, set: { n: 9 } }] }],
  ['of a section not held', null, { base: 1, rows: [] }],
  ['of a stub', { revision: 1, stub: { count: 9, stub: true } }, { base: 1, rows: [] }],
  ['with a row the base has not', { revision: 1, value: rows(1) }, { base: 1, order: [0, 2], rows: [] }],
  ['that changes a row there is not', { revision: 1, value: rows(1) }, { base: 1, rows: [{ at: 2, set: { n: 9 } }] }],
  ['that leaves a new row untold', { revision: 1, value: rows(1) }, { base: 1, order: [0, null], rows: [] }],
];
for (const [name, held, patch] of unusable) {
  test(`a patch ${name} changes nothing and asks for the whole list once`, async (t) => {
    const { conn, client, feed, asked, refetches } = await setup(t);
    feed.snapshot(held ? [{ section: 'agentPool', ...held }] : []);
    await settle();
    const before = client.store.section('agentPool');
    feed.update({ revision: 3, patch });
    feed.update({ revision: 4, patch: { base: 3, rows: [{ at: 0, set: { n: 10 } }] } });
    const requests = await asked();
    assert.deepEqual(
      requests.map(({ method, params }) => [method, params]),
      [['app/subscribe', {}]],
      'one attach without a position, however many patches come'
    );
    assert.equal(client.store.section('agentPool'), before, 'what was held stands');
    assert.equal(refetches().length, 1);

    // The lane it replaces ends; the new one starts with the whole list, and patches run on from it.
    reply(conn, requests[0]?.id, 'snapshot', feed.seq + 1, 'as2');
    feed.snapshot([{ section: 'agentPool', revision: 4, value: rows(4) }]);
    feed.update({ revision: 5, patch: { base: 4, rows: [{ at: 1, set: { n: 5 } }] } });
    assert.deepEqual(await asked(), []);
    assert.deepEqual(pool(client), [
      { sessionId: 'a', n: 4 },
      { sessionId: 'b', n: 5 },
    ]);
    assert.equal(refetches().length, 1);

    // It is asked for again when it is needed again.
    feed.update({ revision: 9, patch: { base: 8, rows: [] } });
    assert.deepEqual(
      (await asked()).map(({ params }) => params),
      [{}]
    );
  });
}

for (const [ends, answered] of [
  ['the answer', false],
  ['the whole list the answer promised', true],
] as const) {
  test(`a connection that ends before ${ends} came asks for the whole list on the next one`, async (t) => {
    const { net, conn, client, feed, asked } = await setup(t);
    feed.snapshot([{ section: 'agentPool', revision: 1, value: rows(1) }]);
    feed.update({ revision: 3, patch: { base: 2, rows: [] } });
    const [refetch] = await asked();
    if (answered) reply(conn, refetch?.id, 'snapshot', feed.seq + 1, 'as2');
    await settle();
    conn.serverClose(1006);
    const again = await net.accept();
    await initialize(again);
    const attach = await next(again);
    assert.deepEqual([attach.method, attach.params], ['app/subscribe', {}]);
    reply(again, attach.id, 'snapshot', 3, 'as3');
    const whole = new Feed(again, 2);
    whole.snapshot([{ section: 'agentPool', revision: 3, value: rows(3) }]);
    whole.update({ revision: 4, patch: { base: 3, rows: [{ at: 0, set: { n: 4 } }] } });
    await settle();
    assert.deepEqual(
      pool(client).map(({ n }) => n),
      [4, 3]
    );

    // The whole list is a position to resume from again.
    again.serverClose(1006);
    const third = await net.accept();
    await initialize(third);
    assert.deepEqual((await next(third)).params, { resumeFrom: { epoch: 'ae', seq: 3 } });
  });
}

test('a reconnect in reach replays the missed patches on the list the client kept', async (t) => {
  const { net, conn, client, feed, refetches } = await setup(t);
  feed.snapshot([{ section: 'agentPool', revision: 1, value: rows(1) }]);
  feed.update({ revision: 2, patch: { base: 1, rows: [{ at: 0, set: { n: 2 } }] } });
  await settle();
  conn.serverClose(1006);
  const again = await net.accept();
  await initialize(again);
  const attach = await next(again);
  assert.deepEqual(attach.params, { resumeFrom: { epoch: 'ae', seq: 1 } });
  reply(again, attach.id, 'replay', 2, 'as2');
  const missed = new Feed(again, 1);
  missed.update({ revision: 3, patch: { base: 2, order: [1, 0], rows: [] } });
  missed.update({ revision: 4, patch: { base: 3, rows: [{ at: 0, set: { n: 4 } }] } });
  await settle();
  assert.deepEqual(pool(client), [
    { sessionId: 'b', n: 4 },
    { sessionId: 'a', n: 2 },
  ]);
  assert.deepEqual(refetches(), []);
});
