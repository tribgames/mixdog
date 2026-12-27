// The link life-cycle lines the host logs (`ConnectOptions.onDiagnostic`): a drop says what it cost, a reconnect says how many
// subscriptions came back, a violation names a fixed category. Every wait is on the line itself or on the mock transport's own signal.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { connect } from '../src/client.ts';
import { type MockConn, MockNetwork } from '../src/mock.ts';

const options = JSON.parse(readFileSync(new URL('../conformance/options.json', import.meta.url), 'utf8'));
const attached = { subscription: { epoch: 'e1', startSeq: 1 } };

async function rig(sink?: (event: string, fields: Record<string, unknown>) => void) {
  const net = new MockNetwork();
  const lines: Array<{ event: string; fields: Record<string, unknown> }> = [];
  const waiting = new Map<string, Array<() => void>>();
  const diagnostic = (event: string, fields: Record<string, unknown>): void => {
    lines.push({ event, fields });
    for (const resolve of waiting.get(event)?.splice(0) ?? []) resolve();
    sink?.(event, fields);
  };
  /** Resolves when the next line of `event` is written. */
  const line = (event: string): Promise<void> =>
    new Promise((resolve) => waiting.set(event, [...(waiting.get(event) ?? []), resolve]));
  const connecting = connect({
    target: { id: 'local' },
    connector: net,
    clientInfo: options.clientInfo,
    capabilities: options.capabilities,
    clock: { sleep: () => Promise.resolve() },
    random: () => options.jitterUnit,
    ladder: options.ladder,
    onDiagnostic: diagnostic,
  });
  const handshake = async (): Promise<MockConn> => {
    const conn = await net.accept();
    const init = JSON.parse(await conn.nextSent());
    conn.serverSend({ id: init.id, result: { ...options.initializeResult, serverInstanceId: 'i1' } });
    await conn.nextSent();
    return conn;
  };
  const conn = await handshake();
  return {
    client: await connecting,
    conn,
    handshake,
    lines,
    line,
    of: (event: string) => lines.filter((l) => l.event === event),
  };
}

test('a protocol violation is logged under a fixed category, never with the feed id or exception text of what failed', async () => {
  const { client, conn, line, of } = await rig();
  const resumed = client.resumeThread('secret-feed-id', { lastItems: 5 });
  const resume = JSON.parse(await conn.nextSent());
  conn.serverSend({ id: resume.id, result: attached });
  await resumed;
  const violation = line('link-violation');
  conn.serverSend({
    method: 'thread/runtime/updated',
    params: {},
    feed: { id: 'secret-feed-id', epoch: 'e1', seq: 9 },
  });
  await violation;
  assert.equal(of('link-violation')[0]!.fields.category, 'feed gap');
  const { feedKind, method, hadPosition, epochChanged, expectedSeq, receivedSeq } = of('link-violation')[0]!.fields;
  assert.deepEqual(
    { feedKind, method, hadPosition, epochChanged, expectedSeq, receivedSeq },
    {
      feedKind: 'thread',
      method: 'thread/runtime/updated',
      hadPosition: true,
      epochChanged: false,
      expectedSeq: 1,
      receivedSeq: 9,
    },
    'what identifies the gap: the kind of feed, the notification, the positions'
  );
  assert.equal(JSON.stringify(of('link-violation')).includes('secret-feed-id'), false);
  await client.close();
});

test("a gap on a notification the method table does not list logs the method as unknown, never the peer's text", async () => {
  const { client, conn, line, of } = await rig();
  const resumed = client.resumeThread('t1', { lastItems: 5 });
  conn.serverSend({ id: JSON.parse(await conn.nextSent()).id, result: attached });
  await resumed;
  const violation = line('link-violation');
  conn.serverSend({ method: 'x/secret-content', params: {}, feed: { id: 't1', epoch: 'e1', seq: 4 } });
  await violation;
  assert.equal(of('link-violation')[0]!.fields.method, 'unknown');
  assert.equal(JSON.stringify(of('link-violation')).includes('secret-content'), false);
  await client.close();
});
