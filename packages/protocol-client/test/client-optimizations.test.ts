import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import {
  ClientFailure,
  connect,
  fromB64,
  setClientFailureText as setFailureTextFromClient,
  toB64,
} from '../src/client.ts';
import { setClientFailureText as setFailureTextFromLeaf } from '../src/failure-text.ts';
import { setClientFailureText as setFailureTextFromIndex } from '../src/index.ts';
import { MockNetwork } from '../src/mock.ts';
import { sessionReducer } from '../src/session-state.ts';
import type { SessionFold } from '../src/session-state.ts';

const options = JSON.parse(readFileSync(new URL('../conformance/options.json', import.meta.url), 'utf8'));
const thread = (id: string) => ({
  id,
  preview: '',
  title: '',
  updatedAt: 1,
  messageCount: 0,
  cwd: '/w',
  classification: {},
  projectPath: null,
});

function makePatternBytes(length: number): Uint8Array {
  const out = new Uint8Array(length);
  for (let i = 0; i < length; i++) out[i] = (i * 31 + 17) & 0xff;
  return out;
}

test('toB64/fromB64 handle empty arrays, non-zero byteOffset subarrays, and multi-chunk payloads across Node and browser fallback paths', () => {
  const full256 = new Uint8Array(256);
  for (let i = 0; i < 256; i++) full256[i] = i;
  const largeBacking = makePatternBytes(25_000);

  const cases: Array<{ name: string; bytes: Uint8Array }> = [
    { name: 'empty', bytes: new Uint8Array(0) },
    { name: 'empty subarray at non-zero offset', bytes: full256.subarray(19, 19) },
    { name: '1 byte', bytes: new Uint8Array([0xab]) },
    { name: '2 bytes', bytes: new Uint8Array([0xab, 0xcd]) },
    { name: '3 bytes', bytes: new Uint8Array([0xab, 0xcd, 0xef]) },
    { name: 'all 256 byte values', bytes: full256 },
    { name: 'small non-zero byteOffset subarray', bytes: full256.subarray(7, 42) },
    { name: 'multi-chunk > 8192 bytes', bytes: makePatternBytes(20_000) },
    { name: 'multi-chunk non-zero byteOffset subarray', bytes: largeBacking.subarray(13, 13 + 19_500) },
  ];

  const expectedByCase = cases.map(({ bytes }) =>
    Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).toString('base64')
  );

  // 1. Node Buffer path
  for (let i = 0; i < cases.length; i++) {
    const { name, bytes } = cases[i]!;
    const encoded = toB64(bytes);
    assert.equal(encoded, expectedByCase[i], `Node toB64 mismatch for ${name}`);
    const decoded = fromB64(encoded);
    assert.equal(Object.getPrototypeOf(decoded), Uint8Array.prototype, `fromB64 returns plain Uint8Array for ${name}`);
    assert.deepEqual(decoded, new Uint8Array(bytes), `Node fromB64 mismatch for ${name}`);
  }

  const g = globalThis as { Buffer?: typeof Buffer };
  const proto = Uint8Array.prototype as Uint8Array & { toBase64?: () => string };
  const ctor = Uint8Array as Uint8ArrayConstructor & { fromBase64?: (s: string) => Uint8Array };
  const savedBuffer = g.Buffer;
  const savedToBase64 = Object.getOwnPropertyDescriptor(proto, 'toBase64');
  const savedFromBase64 = Object.getOwnPropertyDescriptor(ctor, 'fromBase64');

  // 2. Browser native Uint8Array.prototype.toBase64 / Uint8Array.fromBase64 path
  try {
    g.Buffer = undefined;
    let toCalls = 0;
    let fromCalls = 0;
    Object.defineProperty(proto, 'toBase64', {
      configurable: true,
      writable: true,
      value(this: Uint8Array): string {
        toCalls++;
        return savedBuffer!.from(this.buffer, this.byteOffset, this.byteLength).toString('base64');
      },
    });
    Object.defineProperty(ctor, 'fromBase64', {
      configurable: true,
      writable: true,
      value(s: string): Uint8Array {
        fromCalls++;
        const buf = savedBuffer!.from(s, 'base64');
        return new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength);
      },
    });

    for (let i = 0; i < cases.length; i++) {
      const { name, bytes } = cases[i]!;
      const encoded = toB64(bytes);
      assert.equal(encoded, expectedByCase[i], `native browser toB64 mismatch for ${name}`);
      const decoded = fromB64(encoded);
      assert.deepEqual(decoded, new Uint8Array(bytes), `native browser fromB64 mismatch for ${name}`);
    }
    assert.equal(toCalls, cases.length, 'native Uint8Array.prototype.toBase64 was used');
    assert.equal(fromCalls, cases.length, 'native Uint8Array.fromBase64 was used');
  } finally {
    g.Buffer = savedBuffer;
    if (savedToBase64) Object.defineProperty(proto, 'toBase64', savedToBase64);
    else delete proto.toBase64;
    if (savedFromBase64) Object.defineProperty(ctor, 'fromBase64', savedFromBase64);
    else delete ctor.fromBase64;
  }

  // 3. Browser fallback (chunked String.fromCharCode + btoa / atob loop) path
  try {
    g.Buffer = undefined;
    Object.defineProperty(proto, 'toBase64', { configurable: true, writable: true, value: undefined });
    Object.defineProperty(ctor, 'fromBase64', { configurable: true, writable: true, value: undefined });

    for (let i = 0; i < cases.length; i++) {
      const { name, bytes } = cases[i]!;
      const encoded = toB64(bytes);
      assert.equal(encoded, expectedByCase[i], `browser fallback toB64 mismatch for ${name}`);
      const decoded = fromB64(encoded);
      assert.equal(
        Object.getPrototypeOf(decoded),
        Uint8Array.prototype,
        `fallback fromB64 returns Uint8Array for ${name}`
      );
      assert.deepEqual(decoded, new Uint8Array(bytes), `browser fallback fromB64 mismatch for ${name}`);
    }
  } finally {
    g.Buffer = savedBuffer;
    if (savedToBase64) Object.defineProperty(proto, 'toBase64', savedToBase64);
    else delete proto.toBase64;
    if (savedFromBase64) Object.defineProperty(ctor, 'fromBase64', savedFromBase64);
    else delete ctor.fromBase64;
  }
});

test('fromB64 rejects malformed base64 and accepts atob-valid whitespace/unpadded forms identically across Node and fallback paths', () => {
  const invalidInputs = ['YQ!!', 'AQ-_', 'A', 'YWJj=', 'YQ=', 'Y===', '====', '==', '=', 'YQ==YQ==', 'Y\vQ==', 'Y Q!!'];
  const validWithFormatting: Array<{ input: string; expected: Uint8Array }> = [
    { input: '   \t\r\n\f ', expected: new Uint8Array(0) },
    { input: 'YQ', expected: new Uint8Array([0x61]) },
    { input: 'Y Q\n=\r\t\f=', expected: new Uint8Array([0x61]) },
    { input: 'YQo', expected: new Uint8Array([0x61, 0x0a]) },
  ];

  // 1. Node Buffer fast path
  for (const bad of invalidInputs) {
    assert.throws(() => fromB64(bad), `Node fast path should reject ${JSON.stringify(bad)}`);
  }
  for (const { input, expected } of validWithFormatting) {
    assert.deepEqual(fromB64(input), expected, `Node fast path should decode ${JSON.stringify(input)}`);
  }

  // 2. Browser atob fallback path
  const g = globalThis as { Buffer?: typeof Buffer };
  const ctor = Uint8Array as Uint8ArrayConstructor & { fromBase64?: (s: string) => Uint8Array };
  const savedBuffer = g.Buffer;
  const savedFromBase64 = Object.getOwnPropertyDescriptor(ctor, 'fromBase64');
  try {
    g.Buffer = undefined;
    Object.defineProperty(ctor, 'fromBase64', { configurable: true, writable: true, value: undefined });

    for (const bad of invalidInputs) {
      assert.throws(() => fromB64(bad), `fallback path should reject ${JSON.stringify(bad)}`);
    }
    for (const { input, expected } of validWithFormatting) {
      assert.deepEqual(fromB64(input), expected, `fallback path should decode ${JSON.stringify(input)}`);
    }
  } finally {
    g.Buffer = savedBuffer;
    if (savedFromBase64) Object.defineProperty(ctor, 'fromBase64', savedFromBase64);
    else delete ctor.fromBase64;
  }
});

test('inbox drains large bursts in exact order across budget yields and compaction, preserving trailing close order and subsequent reconnect frames', {
  timeout: 20_000,
}, async () => {
  const macrotask = () => new Promise<void>((r) => setImmediate(r));
  const observedTitles: string[] = [];
  let closedAtAppliedCount = -1;
  let t = 0;
  const net = new MockNetwork();
  const connecting = connect<SessionFold>({
    target: { id: 'local' },
    connector: net,
    clientInfo: options.clientInfo,
    capabilities: options.capabilities,
    threadReducer: {
      ...sessionReducer,
      apply(state, event) {
        if (event.method === 'thread/name/updated') {
          const title = (event.params as { title?: string }).title;
          if (title) observedTitles.push(title);
        }
        return sessionReducer.apply(state, event);
      },
    },
    clock: { sleep: () => Promise.resolve() },
    random: () => 0,
    // Every frame after the first in a turn exceeds the budget, forcing queuing + inbox draining across compaction boundaries.
    turn: { budgetMs: 0, now: () => ++t },
  });

  const conn = await net.accept();
  const init = JSON.parse(await conn.nextSent());
  conn.serverSend({ id: init.id, result: { ...options.initializeResult, serverInstanceId: 's1' } });
  await conn.nextSent();
  const client = await connecting;
  client.on((e) => {
    if (e.type === 'status' && e.status.state === 'reconnecting' && closedAtAppliedCount === -1) {
      closedAtAppliedCount = observedTitles.length;
    }
  });

  try {
    const resumed = client.resumeThread('t0', { lastItems: 50 });
    const req = JSON.parse(await conn.nextSent());
    conn.serverSend({
      id: req.id,
      result: { thread: thread('t0'), subscription: { id: 'sub-t0', mode: 'snapshot', epoch: 'e1', startSeq: 1 } },
    });
    await resumed;
    await macrotask();
    conn.serverSend({
      method: 'thread/snapshot',
      params: { thread: thread('t0'), items: [], state: { title: 'T0' }, hasOlder: false },
      feed: { id: 't0', epoch: 'e1', seq: 0 },
    });
    for (let i = 0; i < 8 && !client.store.thread('t0'); i++) await macrotask();
    assert.ok(client.store.thread('t0'), 'initial snapshot folded');

    // Send 200 frames (> 64 compaction threshold, multiple compactions) and immediately close the link.
    const BURST = 200;
    for (let seq = 1; seq <= BURST; seq++) {
      conn.serverSend({
        method: 'thread/name/updated',
        params: { threadId: 't0', title: `b${seq}` },
        feed: { id: 't0', epoch: 'e1', seq },
      });
    }
    conn.serverClose(1006, 'burst-end');

    // Wait for reconnect socket to be accepted, which only happens after the trailing close sentinel runs.
    const conn2 = await net.accept();
    for (let turn = 0; observedTitles.length < BURST && turn < 5_000; turn++) await macrotask();

    assert.equal(observedTitles.length, BURST, 'every burst frame was processed before reconnect');
    assert.equal(closedAtAppliedCount, BURST, 'close sentinel waited until all queued burst frames drained');
    for (let i = 0; i < BURST; i++) {
      assert.equal(observedTitles[i], `b${i + 1}`, `burst frame ${i + 1} stayed in FIFO order`);
    }

    // Complete reconnect handshake and verify a fresh burst drains cleanly after inbox reset.
    const init2 = JSON.parse(await conn2.nextSent());
    conn2.serverSend({ id: init2.id, result: { ...options.initializeResult, serverInstanceId: 's1' } });
    await conn2.nextSent();
    const restoreReq = JSON.parse(await conn2.nextSent());
    conn2.serverSend({
      id: restoreReq.id,
      result: {
        thread: thread('t0'),
        subscription: { id: 'sub-t0-2', mode: 'replay', epoch: 'e1', startSeq: BURST + 1 },
      },
    });
    await macrotask();
    conn2.serverSend({
      method: 'thread/name/updated',
      params: { threadId: 't0', title: 'after-reconnect' },
      feed: { id: 't0', epoch: 'e1', seq: BURST + 1 },
    });
    for (let turn = 0; observedTitles.length < BURST + 1 && turn < 1_000; turn++) await macrotask();
    assert.equal(observedTitles[BURST], 'after-reconnect');
  } finally {
    await client.close();
  }
});

test('failure-text subpath export matches client.ts and index.ts exports and controls ClientFailure messages', async () => {
  const subpath = await import('@mixdog/protocol-client/failure-text');
  assert.equal(subpath.setClientFailureText, setFailureTextFromLeaf);
  assert.equal(setFailureTextFromClient, setFailureTextFromLeaf);
  assert.equal(setFailureTextFromIndex, setFailureTextFromLeaf);

  try {
    subpath.setClientFailureText((detail) => (detail.kind === 'connectionLost' ? 'Custom lost text' : undefined));
    assert.equal(new ClientFailure({ kind: 'connectionLost' }).message, 'Custom lost text');
    assert.equal(new ClientFailure({ kind: 'clientClosed' }).message, 'clientClosed');

    setFailureTextFromIndex(() => undefined);
    assert.equal(new ClientFailure({ kind: 'connectionLost' }).message, 'connectionLost');
  } finally {
    subpath.setClientFailureText(() => undefined);
  }
});
