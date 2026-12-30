// A call's `sent` option is threaded to the writer's `send(text, sent)` of that call's own request frame -- wherever the method waits before
// writing (the connection coming back, a digest) and whichever method writes -- and a call that never writes hands nothing over. Every wait
// here is on an explicit signal: the connection's status, the transport's write hook, or the call's own settle.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import type { SentClaim, TransportSink, TransportWriter } from '../src/api.ts';
import { connect } from '../src/client.ts';
import { type MockConn, MockNetwork } from '../src/mock.ts';

const options = JSON.parse(readFileSync(new URL('../conformance/options.json', import.meta.url), 'utf8'));

interface Frame {
  readonly body: { id?: number; method?: string; params?: Record<string, unknown> };
  readonly sent: SentClaim | undefined;
  /** Handed over as a value (`sendValue`), not as text. */
  readonly value?: true;
}

/** `values`: the transport takes frames as values (`sendValue`) and, as a session without binary records does, writes their bytes
 *  to the core as standard base64. */
async function rig(limits: Record<string, unknown> = {}, { values = false } = {}) {
  const net = new MockNetwork();
  const frames: Frame[] = [];
  const onFrame = new Set<() => void>();
  const open = net.open.bind(net);
  net.open = async (target, sink: TransportSink): Promise<TransportWriter> => {
    const writer = await open(target, sink);
    const took = (frame: Frame) => {
      frames.push(frame);
      for (const notify of [...onFrame]) notify();
      frame.sent?.(Promise.resolve());
    };
    // As a transport does: the claim of a request frame is given the completion of that frame (here, at once).
    return {
      ...writer,
      send: (text, sent) => {
        took({ body: JSON.parse(text), sent });
        return writer.send(text);
      },
      ...(values
        ? {
            sendValue: (frame: Record<string, unknown>, sent?: SentClaim) => {
              took({ body: frame, sent, value: true });
              return writer.send(
                JSON.stringify(frame, (_key, value: unknown) =>
                  value instanceof Uint8Array ? Buffer.from(value).toString('base64') : value
                )
              );
            },
          }
        : {}),
    };
  };
  const connecting = connect({
    target: { id: 'local' },
    connector: net,
    clientInfo: options.clientInfo,
    capabilities: options.capabilities,
    clock: { sleep: () => Promise.resolve() },
    turn: { now: () => 0 },
    random: () => options.jitterUnit,
    ladder: options.ladder,
  });
  const handshake = async (serverInstanceId = 'i1'): Promise<MockConn> => {
    const conn = await net.accept();
    const init = JSON.parse(await conn.nextSent());
    conn.serverSend({
      id: init.id,
      result: {
        ...options.initializeResult,
        limits: { ...options.initializeResult.limits, ...limits },
        serverInstanceId,
      },
    });
    await conn.nextSent();
    return conn;
  };
  let conn = await handshake();
  const client = await connecting;
  /** Resolves on the next status change to `state`. */
  const statusIs = (state: string): Promise<void> =>
    new Promise((resolve) => {
      const off = client.on((event) => {
        if (event.type === 'status' && event.status.state === state) {
          off();
          resolve();
        }
      });
    });
  const answerNext = async (result: unknown = {}): Promise<{ id: number; method: string }> => {
    const frame = JSON.parse(await conn.nextSent());
    conn.serverSend({ id: frame.id, result });
    return frame;
  };
  const waitPuts = async (count: number): Promise<void> => {
    if (putsOf(frames).length < count) {
      await new Promise<void>((resolve) => {
        const check = () => {
          if (putsOf(frames).length >= count) {
            onFrame.delete(check);
            resolve();
          }
        };
        onFrame.add(check);
      });
    }
    // Drain any chunks queued in the same dispatch turn before asserting exact counts.
    await new Promise<void>((resolve) => setImmediate(resolve));
  };
  return {
    client,
    frames,
    waitPuts,
    answerNext,
    /** The next request the client writes, unanswered. */
    next: async (): Promise<{ id: number; method: string; params: { offset?: number } }> =>
      JSON.parse(await conn.nextSent()),
    reply: (frame: unknown) => conn.serverSend(frame as never),
    /** An answer a transport hands over as a value it decoded itself (raw bytes in it). */
    replyValue: (frame: unknown) => (conn as unknown as { sink: TransportSink }).sink.message?.(frame),
    statusIs,
    /** Resolves with the length of the frame log at the moment the client went `reconnecting`: what follows belongs to the next connection. */
    lose: async (): Promise<number> => {
      const down = statusIs('reconnecting');
      conn.serverClose(1006);
      await down;
      return frames.length;
    },
    /** `serverInstanceId` other than the first connection's: the core restarted meanwhile. */
    reconnect: async (serverInstanceId?: string) => {
      const up = statusIs('ready');
      conn = await handshake(serverInstanceId);
      await up;
    },
  };
}

const CALL = 'thread/list';

/** The call's frame comes after the `initialized` of the connection made after `reconnectingAt` (a log index), not after the original handshake's. */
export function writtenAfterReconnectHandshake(
  methods: readonly (string | undefined)[],
  reconnectingAt: number
): boolean {
  const written = methods.indexOf(CALL);
  if (written < 0) return false;
  const initialized = methods.lastIndexOf('initialized', written);
  return initialized >= reconnectingAt;
}

/** A claim that records what it was given; the promise it received is wrapped so awaiting the record does not wait for the frame. */
const recorder = () => {
  const got: Array<Promise<void>> = [];
  return { got, claim: ((sent: Promise<void>) => void got.push(sent)) as SentClaim };
};

test('a call asked while the connection is down writes nothing then, and hands its frame to its claim once the connection is back', async () => {
  const { client, frames, lose, reconnect, answerNext } = await rig();
  const reconnectingAt = await lose();
  const mine = recorder();
  const call = client.call(CALL, {} as never, { sent: mine.claim });
  void call.catch(() => undefined);
  await reconnect();
  const methods = frames.map((frame) => frame.body.method);
  // `initialized` is the last frame of the new handshake: the call's frame, if it had been written while down, would precede it.
  assert.ok(
    writtenAfterReconnectHandshake(methods, reconnectingAt),
    'the call is written after the new connection is ready'
  );
  const written = methods.indexOf(CALL);
  assert.ok(frames[written]?.sent, "the frame carries this call's claim");
  await answerNext();
  assert.equal(mine.got.length, 1);
});

test('a secret is written at once or rejected, whoever calls: never kept for a connection, a retry or a reconciliation', async () => {
  const { client, frames, lose, reconnect, next, reply, answerNext } = await rig();
  const secret = { requestId: 'secret_step-12345678', secret: 'only once' };
  const provide = () => client.call('approval/provideSecret', secret as never);
  const kindOf = (call: Promise<unknown>) =>
    call.then(
      () => 'answered',
      (error: { detail?: { kind?: string } }) => error.detail?.kind
    );
  const carrying = () => frames.filter((frame) => JSON.stringify(frame.body).includes('only once')).length;

  const busy = kindOf(provide());
  reply({
    id: (await next()).id,
    error: { code: -32001, message: 'busy', data: { reason: 'inflightLimit', class: 'C2' } },
  });
  assert.equal(await busy, 'rpc');
  const cut = kindOf(provide());
  await next();
  await lose();
  assert.equal(await cut, 'connectionLost', 'its outcome is unknown and nothing asks for it');
  assert.equal(await kindOf(provide()), 'connectionLost', 'none waits for the link');
  assert.equal(carrying(), 2);
  await reconnect();
  void client.call(CALL, {} as never).catch(() => undefined);
  assert.equal((await answerNext()).method, CALL, 'the next frame is the next call, not an op/status');
  assert.equal(carrying(), 2);
});

test('thread/resume passes its claim to its own frame', async () => {
  const { client, answerNext } = await rig();
  const mine = recorder();
  const resumed = client.resumeThread('t1', { lastItems: 5 }, { sent: mine.claim });
  void resumed.catch(() => undefined);
  const frame = await answerNext({});
  assert.equal(frame.method, 'thread/resume');
  // The frame's departure reaches the caller's claim (the client observes it on the way, for the calls that join this resume).
  assert.equal(mine.got.length, 1);
});

test('a multi-chunk upload hands its claim to the last chunk, once: the upload has left when its last chunk has', async () => {
  const { client, frames, answerNext } = await rig();
  const chunk = options.initializeResult.limits.maxBlobPutChunkBytes as number;
  const mine = recorder();
  const uploaded = client.putBlob(new Uint8Array(chunk * 2 + 10), 'application/octet-stream', { sent: mine.claim });
  void uploaded.catch(() => undefined);
  await answerNext({});
  await answerNext({});
  await answerNext({});
  await uploaded;
  assert.equal(mine.got.length, 1, 'the third and last chunk carries the claim, once');
  const puts = frames.filter((f) => f.body.method === 'blob/put');
  assert.equal(puts.length, 3);
  assert.deepEqual(
    puts.map((f) => f.sent === mine.claim),
    [false, false, true]
  );
});

type PutFrame = { id: number; method: string; params: { offset: number } };
const putsOf = (frames: Array<{ body: unknown }>): PutFrame[] =>
  frames.map((f) => f.body as PutFrame).filter((b) => b.method === 'blob/put');
const putAt = (frames: Array<{ body: unknown }>, index: number): PutFrame => {
  const put = putsOf(frames)[index];
  if (!put) throw new Error(`no chunk ${index}`);
  return put;
};

test('a multi-chunk put sends the next chunk before the first is answered, within maxUploadInFlightBytes', async () => {
  const { client, frames, waitPuts, reply } = await rig();
  const limits = options.initializeResult.limits;
  const chunk = limits.maxBlobPutChunkBytes as number;
  const wire = 4 * Math.ceil(chunk / 3);
  const fit = Math.floor((limits.maxUploadInFlightBytes as number) / wire);
  const total = fit + 2;
  const uploaded = client.putBlob(new Uint8Array(chunk * total), 'application/octet-stream');
  await waitPuts(fit);
  assert.equal(putsOf(frames).length, fit, 'every chunk the budget holds is out before any answer');
  assert.deepEqual(
    putsOf(frames).map((p) => p.params.offset),
    Array.from({ length: fit }, (_, i) => i * chunk),
    'in order'
  );
  reply({ id: putAt(frames, 0).id, result: {} });
  await waitPuts(fit + 1);
  assert.equal(putsOf(frames).length, fit + 1, 'an answer frees budget for the next chunk');
  for (const put of putsOf(frames).slice(1)) reply({ id: put.id, result: {} });
  await waitPuts(total);
  reply({ id: putAt(frames, fit + 1).id, result: {} });
  const ref = await uploaded;
  assert.equal(ref.blob.bytes, chunk * total);
  assert.equal(putsOf(frames).length, total, 'nothing is sent twice');
});

test('a core that states no in-flight budget is served one chunk at a time', async () => {
  const { client, frames, waitPuts, reply } = await rig({ maxUploadInFlightBytes: 0 });
  const chunk = options.initializeResult.limits.maxBlobPutChunkBytes as number;
  const uploaded = client.putBlob(new Uint8Array(chunk * 2), 'application/octet-stream');
  await waitPuts(1);
  assert.equal(putsOf(frames).length, 1);
  reply({ id: putAt(frames, 0).id, result: {} });
  await waitPuts(2);
  assert.equal(putsOf(frames).length, 2);
  reply({ id: putAt(frames, 1).id, result: {} });
  await uploaded;
});

test('a chunk failing mid-way fails the put once with its error, and no chunk is sent after it', async () => {
  const { client, frames, waitPuts, reply } = await rig();
  const chunk = options.initializeResult.limits.maxBlobPutChunkBytes as number;
  let progress = 0;
  const uploaded = client.putBlob(new Uint8Array(chunk * 3), 'application/octet-stream', {
    onChunkAccepted: () => {
      progress += 1;
    },
  });
  const outcome = uploaded.then(
    () => 'resolved',
    (error: Error) => error.message
  );
  await waitPuts(3);
  const [first, second, third] = putsOf(frames) as [PutFrame, PutFrame, PutFrame];
  reply({ id: first.id, result: {} });
  reply({
    id: second.id,
    error: { code: -32603, message: 'disk full', data: { reason: 'internal', incidentId: 'x' } },
  });
  reply({ id: third.id, result: {} });
  assert.match(await outcome, /disk full/);
  assert.equal(putsOf(frames).length, 3, 'no chunk is uploaded again or after the failure');
  assert.equal(progress, 2, 'the answered chunks were reported once each');
});

test('chunks the core refuses as out of order resume from the bytes it holds, nothing already held is sent again', async () => {
  const { client, frames, waitPuts, reply } = await rig();
  const chunk = options.initializeResult.limits.maxBlobPutChunkBytes as number;
  const uploaded = client.putBlob(new Uint8Array(chunk * 3), 'application/octet-stream');
  await waitPuts(3);
  const [first, second, third] = putsOf(frames) as [PutFrame, PutFrame, PutFrame];
  const outOfOrder = {
    code: -32602,
    message: 'invalid params',
    data: { reason: 'invalidParams', path: 'offset', expected: 'the next byte after those already received' },
  };
  reply({ id: first.id, result: {} });
  reply({ id: second.id, error: outOfOrder });
  reply({ id: third.id, error: outOfOrder });
  await waitPuts(4);
  const resumed = putsOf(frames);
  assert.equal(resumed.length, 4);
  assert.equal(putAt(frames, 3).params.offset, chunk, 'it resumes after the acknowledged chunk');
  reply({ id: putAt(frames, 3).id, result: {} });
  await waitPuts(5);
  assert.equal(putAt(frames, 4).params.offset, chunk * 2);
  reply({ id: putAt(frames, 4).id, result: {} });
  await uploaded;
  assert.equal(putsOf(frames).length, 5);
});

// blob.rs `already_stored`: a continuation chunk of a digest the core holds no staging for.
const DROPPED = {
  code: -32602,
  message: 'invalid params',
  data: { reason: 'invalidParams', path: 'offset', expected: '0: no upload of this blob is in progress' },
};

/** A three-chunk upload served one chunk at a time; `answer` takes its next chunk, which must be at `offset`, or fails on the put's outcome. */
async function droppedUpload() {
  const harness = await rig({ maxUploadInFlightBytes: 0 });
  const chunk = options.initializeResult.limits.maxBlobPutChunkBytes as number;
  const outcome = harness.client.putBlob(new Uint8Array(chunk * 3), 'application/octet-stream').then(
    () => 'resolved',
    (error: unknown) => error
  );
  const step = async () => {
    const put = await Promise.race([harness.next(), outcome]);
    assert.equal(typeof put === 'object' && put !== null && 'method' in put ? put.method : put, 'blob/put');
    return put as { id: number; params: { offset?: number } };
  };
  const answer = async (offset: number, error?: unknown) => {
    const put = await step();
    assert.equal(put.params.offset, offset);
    harness.reply(error === undefined ? { id: put.id, result: {} } : { id: put.id, error });
  };
  return { ...harness, chunk, outcome, step, answer };
}

test('an upload whose core restarted part-way starts again from the first byte on the new core', async () => {
  const { chunk, outcome, step, answer, reply, lose, reconnect } = await droppedUpload();
  await answer(0);
  // Refused before it ran, the chunk waits for its retry; the core restarts meanwhile and the chunk goes to the new one.
  const waiting = await step();
  assert.equal(waiting.params.offset, chunk);
  reply({ id: waiting.id, error: { code: -32001, message: 'busy', data: { reason: 'inflightLimit', class: 'C1' } } });
  await lose();
  await reconnect('i2');
  await answer(chunk, DROPPED);
  await answer(chunk, DROPPED);
  await answer(0);
  await answer(chunk);
  await answer(chunk * 2);
  assert.equal(await outcome, 'resolved');
});

test('an upload the core that acknowledged its bytes dropped fails once with its refusal, nothing sent again from the first byte', async () => {
  const { chunk, outcome, next, answer } = await droppedUpload();
  await answer(0);
  await answer(chunk, DROPPED);
  // From the bytes acknowledged, once: the same core no longer holds them either.
  await answer(chunk, DROPPED);
  const settled = await Promise.race([next(), outcome]);
  const detail = (settled as { detail?: { reason?: string; data?: { path?: string; expected?: string } } }).detail;
  assert.equal(detail?.reason, 'invalidParams', 'the put ends with the core refusal, not another chunk');
  assert.equal(detail?.data?.path, 'offset');
  assert.equal(detail?.data?.expected, DROPPED.data.expected);
});

test("a call that never writes hands nothing over, and the next call's frame is claimed by that call alone", async () => {
  const { client, frames, answerNext } = await rig();
  const refused = recorder();
  await assert.rejects(client.call('no/such/method' as never, {} as never, { sent: refused.claim }));
  const second = recorder();
  void client.call(CALL, {} as never, { sent: second.claim }).catch(() => undefined);
  const frame = await answerNext();
  assert.equal(frame.method, CALL);
  assert.equal(frames.find((f) => f.body.method === CALL)?.sent, second.claim);
  assert.equal(refused.got.length, 0);
  assert.equal(second.got.length, 1);
});

test('an upload to a transport that carries bytes hands each chunk over as its bytes; the core reads the base64 of today', async () => {
  const chunk = options.initializeResult.limits.maxBlobPutChunkBytes as number;
  const bytes = new Uint8Array(chunk + 10).map((_, index) => (index * 7) & 0xff);
  for (const values of [true, false]) {
    const { client, frames, answerNext } = await rig({}, { values });
    const uploaded = client.putBlob(bytes, 'application/octet-stream');
    const read = [await answerNext({}), await answerNext({})] as unknown as PutFrame[];
    await uploaded;
    const puts = frames.filter((frame) => frame.body.method === 'blob/put');
    for (const [index, put] of puts.entries()) {
      const slice = bytes.subarray(index * chunk, (index + 1) * chunk);
      const carried = put.body.params?.bytesB64;
      if (values) {
        assert.ok(put.value && carried instanceof Uint8Array, 'handed over as its bytes');
        assert.deepEqual([...carried], [...slice]);
      } else {
        assert.ok(!put.value);
        assert.equal(carried, Buffer.from(slice).toString('base64'), 'written as base64 by the client, as before');
      }
      assert.equal(
        (read[index] as unknown as { params: { bytesB64: string } }).params.bytesB64,
        Buffer.from(slice).toString('base64'),
        `values: ${values}: the core reads the text of today`
      );
    }
  }
});

test('a Buffer, a Uint8Array of another realm or another byte view is uploaded as its bytes, as before', async () => {
  const chunk = options.initializeResult.limits.maxBlobPutChunkBytes as number;
  const plain = new Uint8Array(chunk + 10).map((_, index) => (index * 5) & 0xff);
  const { runInNewContext } = await import('node:vm');
  const foreign = runInNewContext('new Uint8Array(n)', { n: plain.length }) as Uint8Array;
  foreign.set(plain);
  const inputs: Record<string, Uint8Array> = {
    Buffer: Buffer.from(plain),
    'a Buffer slice': Buffer.concat([Buffer.from([9, 9]), Buffer.from(plain)]).subarray(2),
    'a Uint8Array of another realm': foreign,
    Uint8ClampedArray: new Uint8ClampedArray(plain) as unknown as Uint8Array,
  };
  for (const [kind, bytes] of Object.entries(inputs)) {
    for (const values of [true, false]) {
      const { client, answerNext } = await rig({}, { values });
      const uploaded = client.putBlob(bytes, 'application/octet-stream');
      const read = [await answerNext({}), await answerNext({})] as unknown as Array<{ params: { bytesB64: unknown } }>;
      const ref = await uploaded;
      assert.equal(ref.blob.bytes, plain.length, `${kind}, values: ${values}`);
      read.forEach((put, index) => {
        assert.equal(
          put.params.bytesB64,
          Buffer.from(plain.subarray(index * chunk, (index + 1) * chunk)).toString('base64'),
          `${kind}, values: ${values}: chunk ${index} is the base64 of its bytes`
        );
      });
    }
  }
});

test('a chunk handed over as bytes is measured as its base64: one over the inbound frame bound never leaves', async () => {
  const { client, frames } = await rig({ maxInboundFrameBytes: 4096, maxBlobPutChunkBytes: 4000 }, { values: true });
  await assert.rejects(
    client.putBlob(new Uint8Array(3500), 'application/octet-stream'),
    (error: { detail?: { what?: string }; message: string }) =>
      /over maxInboundFrameBytes 4096/.test(error.detail?.what ?? error.message)
  );
  assert.equal(putsOf(frames).length, 0);
});

test('a blob page a transport hands over as bytes is read as they are', async () => {
  const { client, next, replyValue } = await rig();
  const reading = client.readBlob({
    blob: { digest: `sha256:${'d'.repeat(64)}`, bytes: 5, mediaType: 'text/plain' },
  } as never);
  const read = await next();
  assert.equal(read.method, 'blob/read');
  replyValue({ id: read.id, result: { bytesB64: new Uint8Array([104, 101, 108, 108, 111]) } });
  assert.equal(new TextDecoder().decode(await reading), 'hello');
});
