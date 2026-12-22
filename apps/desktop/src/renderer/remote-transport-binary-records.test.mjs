import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import test from 'node:test';

import {
  acceptRelayE2EEClientHello,
  base64Encode,
  createRelayE2EEChallenge,
  createRelayE2EEClientHandshake,
  generateRelayE2EEServerIdentity,
  packRelayE2EEPlaintext,
  relayE2EEPairingMaterial,
  RELAY_E2EE_RELAY_LANE,
} from '../shared/remote-e2ee.ts';
import {
  REMOTE_TRANSPORT_ATTACHED_TAG,
  REMOTE_TRANSPORT_MAX_PARTS,
  REMOTE_TRANSPORT_MEDIA_TAG,
  REMOTE_TRANSPORT_PART_BYTES,
  REMOTE_TRANSPORT_PART_TAG,
  RemoteTransportAssemblyPool,
  RemoteTransportMessageAssembler,
  RemoteTransportPartAssembler,
  RemoteTransportReceiver,
  RemoteTransportSender,
  decodeRemoteTransportMessage,
  encodeRemoteTransportControl,
  encodeRemoteTransportRecord,
  readRemoteTransportControl,
  readRemoteTransportMediaRecord,
  readRemoteTransportMessage,
  remoteTransportAck,
  remoteTransportRecords,
  splitRemoteTransportPayload,
} from '../shared/remote-transport.ts';
import { rangeBytes } from './remote-file-range.ts';
import { createRemoteTransportPeer } from './remote-transport-peer.ts';

const until = async (condition, what) => {
  const deadline = Date.now() + 20_000;
  while (!(await condition())) {
    if (Date.now() >= deadline) throw new Error(`${what} did not settle`);
    await new Promise((resolve) => setImmediate(resolve));
  }
};

/** A PC before binary records offers the transport without them. */
const OLD_PC = { binaryFrames: 1, deflate: 1, transportWebrtc: 1 };
const NEW_PC = { ...OLD_PC, binaryRecords: 1 };
const CHUNK = 2 * 1024 * 1024;

async function handshake(offer, binaryRecords) {
  const identity = await generateRelayE2EEServerIdentity();
  const challenge = { ...createRelayE2EEChallenge(), ...offer };
  const client = await createRelayE2EEClientHandshake(relayE2EEPairingMaterial(identity), challenge, {
    transportWebrtc: true,
    ...(binaryRecords === false ? { binaryRecords: false } : {}),
  });
  const server = await acceptRelayE2EEClientHello(identity, challenge, client.hello);
  return { identity, challenge, client, server };
}

/** The PC side over the relay: a real server channel, the stream cores, the record format the handshake settled. */
class Desk {
  constructor(server) {
    this.server = server;
    this.sender = new RemoteTransportSender();
    this.receiver = new RemoteTransportReceiver();
    this.assembler = new RemoteTransportMessageAssembler(new RemoteTransportAssemblyPool());
    this.parts = new RemoteTransportPartAssembler(new RemoteTransportAssemblyPool());
    this.apps = [];
    /** The opened plaintext of each application record, as it was packed (binary-record sessions). */
    this.plaintexts = [];
    this.through = 0;
    this.acked = 0;
    this.cursor = 0;
    this.fragment = 0;
    this.recordBytes = 0;
  }
  /** The carrier messages of one record whose plaintext is packed. */
  async seal(plaintext) {
    const box = await this.server.encryptPacked(plaintext);
    this.sender.push(box);
    return encodeRemoteTransportRecord(box);
  }
  /** The carrier messages of one message, as this session's records make it. */
  async records(payload) {
    const out = [];
    if (!this.server.binaryRecords) {
      for (const part of splitRemoteTransportPayload(payload, ++this.fragment)) {
        const box = await this.server.encryptBinary(part);
        this.sender.push(box);
        out.push(...encodeRemoteTransportRecord(box));
      }
      return out;
    }
    const { records, deflate } = remoteTransportRecords(payload);
    for (const record of records) {
      out.push(...(await this.seal(await packRelayE2EEPlaintext(record, this.server.compressionEnabled && deflate))));
    }
    return out;
  }
  async control(message) {
    return encodeRemoteTransportControl(await this.server.sealControl(message, RELAY_E2EE_RELAY_LANE));
  }
  /** Reads what the phone wrote on the relay since the last read. */
  async drain(wire) {
    const fresh = wire.slice(this.cursor);
    this.cursor = wire.length;
    for (const raw of fresh) {
      const message = decodeRemoteTransportMessage(raw);
      if (message.kind === 'control') {
        readRemoteTransportControl(await this.server.openControl(message.box, RELAY_E2EE_RELAY_LANE), 'client');
        continue;
      }
      this.recordBytes += raw.byteLength;
      this.receiver.accept(message, 0);
      for (let next = this.receiver.next(); next; next = this.receiver.next()) {
        if (this.server.binaryRecords) {
          const plaintext = await this.server.decryptRecord(next.box);
          this.receiver.commit(next.sequence, 0);
          this.plaintexts.push(plaintext);
          if (plaintext[0] === REMOTE_TRANSPORT_PART_TAG) {
            const result = this.parts.accept(plaintext, 0);
            if (result.state === 'complete') this.apps.push(readRemoteTransportMessage(result.bytes));
          } else {
            this.apps.push(readRemoteTransportMessage(plaintext));
          }
        } else {
          const value = await this.server.decryptJson(next.box);
          this.receiver.commit(next.sequence, 0);
          const result = this.assembler.accept(value, 0);
          if (result.state === 'complete') this.apps.push(result.payload);
        }
        this.through = next.sequence;
      }
    }
  }
  /** Acknowledges what it took, so the phone's window opens. */
  async ack(peer) {
    if (this.through === this.acked) return;
    this.acked = this.through;
    peer.receiveRelay(await this.control(remoteTransportAck(this.through)));
  }
}

/** A confirmed transport session between a PC offering `offer` and a phone (`binaryRecords: false`: one before them). */
async function session(offer, binaryRecords) {
  const { client, server, challenge } = await handshake(offer, binaryRecords);
  const relay = { sent: [] };
  const delivered = [];
  const media = [];
  const fatal = [];
  const timers = { setTimeout: () => 0, clearTimeout() {} };
  const peer = createRemoteTransportPeer({
    channel: client.channel,
    sessionId: challenge.challenge,
    relay: { send: (data) => relay.sent.push(data), bufferedAmount: () => 0 },
    deliver: (payload) => {
      if (payload?.type === 'e2ee-ready') {
        client.channel.confirmHandshake(payload);
        peer.confirm();
      }
      delivered.push(payload);
    },
    deliverMedia: (id, frame) => media.push({ id, frame }),
    fatal: (error) => fatal.push(error),
    createPeer: () => {
      throw new Error('no direct path in these tests');
    },
    visible: () => true,
    now: () => 1_000,
    timers,
    log() {},
  });
  const desk = new Desk(server);
  for (const raw of await desk.records({ type: 'e2ee-ready', version: 1, ...server.handshakeConfirmation() })) {
    peer.receiveRelay(raw);
  }
  await until(() => delivered.length === 1 || fatal.length > 0, 'e2ee-ready');
  assert.deepEqual(fatal, [], 'the session opened');
  return { peer, desk, relay, delivered, media, fatal, client, server };
}

test('binary records are settled only when the PC offers them and the phone declares them', async () => {
  const both = await handshake(NEW_PC);
  assert.equal(both.client.hello.binaryRecords, 1);
  assert.equal(both.client.channel.binaryRecords, true);
  assert.equal(both.server.binaryRecords, true);

  // A new PC with an old phone: no declaration, both keep the records of today.
  const oldPhone = await handshake(NEW_PC, false);
  assert.equal(oldPhone.client.hello.binaryRecords, undefined);
  assert.equal(oldPhone.server.binaryRecords, false);
  assert.equal(oldPhone.server.transportEnabled, true);

  // An old PC with a new phone: nothing offered, nothing declared.
  const oldPc = await handshake(OLD_PC);
  assert.equal(oldPc.client.hello.binaryRecords, undefined);
  assert.equal(oldPc.client.channel.binaryRecords, false);
  assert.equal(oldPc.server.binaryRecords, false);

  // A declaration nobody offered fails the handshake.
  await assert.rejects(
    () => acceptRelayE2EEClientHello(oldPc.identity, oldPc.challenge, { ...oldPc.client.hello, binaryRecords: 1 }),
    /authentication failed/
  );
});

for (const [name, offer, binaryRecords] of [
  ['a new PC with an old phone', NEW_PC, false],
  ['an old PC with a new phone', OLD_PC, undefined],
]) {
  test(`${name} carries large messages both ways in the fragments of today`, async () => {
    const s = await session(offer, binaryRecords);
    assert.equal(s.client.channel.binaryRecords, false);
    const reply = { id: 4, result: { data: randomBytes(CHUNK).toString('base64') } };
    const records = await s.desk.records(reply);
    assert.ok(records.length > 1);
    for (const raw of records) s.peer.receiveRelay(raw);
    await until(() => s.delivered.length === 2, 'the reply');
    assert.deepEqual(s.delivered[1], reply);
    const upload = { id: 5, method: 'blob/put', params: { data: randomBytes(CHUNK).toString('base64') } };
    await s.peer.send(upload);
    await until(async () => {
      await s.desk.drain(s.relay.sent);
      return s.desk.apps.length === 1;
    }, 'the upload');
    assert.deepEqual(s.desk.apps, [upload]);
    assert.deepEqual(s.fatal, []);
  });
}

test('a 2 MiB incompressible chunk the phone uploads costs about its own size as parts, far more as fragments', async (t) => {
  const data = randomBytes(CHUNK).toString('base64');
  const upload = { id: 7, method: 'blob/put', params: { data } };
  const bytes = {};
  for (const [name, binaryRecords] of [
    ['parts', undefined],
    ['fragments', false],
  ]) {
    const s = await session(NEW_PC, binaryRecords);
    await s.peer.send(upload);
    await until(async () => {
      await s.desk.drain(s.relay.sent);
      return s.desk.apps.length === 1;
    }, `the upload as ${name}`);
    assert.deepEqual(s.desk.apps, [upload], name);
    bytes[name] = s.desk.recordBytes;
  }
  t.diagnostic(`2 MiB chunk uploaded: parts ${bytes.parts} wire bytes, fragments ${bytes.fragments} wire bytes`);
  assert.ok(bytes.parts * 10 <= CHUNK * 11, `parts took ${bytes.parts} bytes for a ${CHUNK}-byte chunk`);
  assert.ok(bytes.parts * 23 <= bytes.fragments * 20, `parts ${bytes.parts} bytes, fragments ${bytes.fragments}`);
});

test("a phone's messages keep their place behind its large call in flight, with binary records or without", async () => {
  // A call larger than the window, then what may depend on it without waiting for its answer: a cancel that names it, and a
  // call the core runs on the same lane in arrival order.
  const big = { id: 9, method: 'voice/transcribeAudio', params: { takeId: 't1', audio: 'x'.repeat(9 * 1024 * 1024) } };
  const cancel = { method: 'voice/transcription/cancel', params: { takeId: 't1' } };
  const call = { id: 10, method: 'thread/list', params: {} };
  for (const binaryRecords of [undefined, false]) {
    const s = await session(NEW_PC, binaryRecords);
    const sent = [s.peer.send(big)];
    await until(() => s.relay.sent.length > 0, 'the first record of the call');
    sent.push(s.peer.send(cancel), s.peer.send(call));
    await until(async () => {
      await s.desk.drain(s.relay.sent);
      await s.desk.ack(s.peer);
      return s.desk.apps.length === 3;
    }, 'every message');
    await Promise.all(sent);
    assert.deepEqual(
      s.desk.apps.map((app) => app.method),
      [big.method, cancel.method, call.method],
      `binary records: ${binaryRecords !== false}`
    );
    assert.deepEqual(s.desk.apps[0], big);
    assert.deepEqual(s.fatal, []);
  }
});

test("the PC's large reply arrives as parts and a media frame as its own bytes", async () => {
  const s = await session(NEW_PC);
  const reply = { id: 11, result: { data: randomBytes(CHUNK).toString('base64') } };
  const records = await s.desk.records(reply);
  const frame = randomBytes(4 + 12 + 64 * 1024 + 16);
  const id = new TextEncoder().encode('m1');
  const mediaRecord = new Uint8Array(2 + id.byteLength + frame.byteLength);
  mediaRecord[0] = REMOTE_TRANSPORT_MEDIA_TAG;
  mediaRecord[1] = id.byteLength;
  mediaRecord.set(id, 2);
  mediaRecord.set(frame, 2 + id.byteLength);
  records.push(...(await s.desk.seal(mediaRecord)));
  for (const raw of records) s.peer.receiveRelay(raw);
  await until(() => s.media.length === 1, 'the media frame');
  assert.deepEqual(s.delivered[1], reply);
  assert.equal(s.media[0].id, 'm1');
  assert.deepEqual(Buffer.from(s.media[0].frame), frame);
  assert.deepEqual(s.fatal, []);
});

/** `0x02 | u32 index | u32 count | bytes` of `size` bytes. */
const part = (index, count, size) => {
  const out = new Uint8Array(9 + size).fill(0x78);
  out[0] = REMOTE_TRANSPORT_PART_TAG;
  const view = new DataView(out.buffer);
  view.setUint32(1, index, false);
  view.setUint32(5, count, false);
  return out;
};

test('the part assembler refuses malformed parts and frees what the message reserved', () => {
  assert.equal(REMOTE_TRANSPORT_MAX_PARTS, 256);
  const full = REMOTE_TRANSPORT_PART_BYTES;
  const four = [0, 1, 2, 3].map((index) => part(index, 5, full));
  for (const [name, parts] of [
    ['a header cut short', [part(0, 2, 0).subarray(0, 8)]],
    ['one part', [part(0, 1, full)]],
    ['no parts', [part(0, 0, full)]],
    ['more parts than a message may have', [part(0, REMOTE_TRANSPORT_MAX_PARTS + 1, full)]],
    ['a first part that is not part 0', [part(1, 3, full)]],
    ['a part skipped', [part(0, 3, full), part(2, 3, 10)]],
    ['a part again', [part(0, 3, full), part(0, 3, full)]],
    ["a second message's parts interleaved", [part(0, 3, full), part(0, 4, full)]],
    ['a short part before the last', [part(0, 3, full - 1)]],
    ['a long part before the last', [part(0, 3, full + 1)]],
    ['an empty last part', [...four, part(4, 5, 0)]],
    ['an oversize last part', [...four, part(4, 5, full + 1)]],
  ]) {
    const pool = new RemoteTransportAssemblyPool();
    const assembler = new RemoteTransportPartAssembler(pool);
    for (const earlier of parts.slice(0, -1)) assert.equal(assembler.accept(earlier, 0).state, 'partial', name);
    assert.throws(() => assembler.accept(parts.at(-1), 0), /remote transport: invalid/, `${name} is refused`);
    assert.equal(pool.usedBytes(), 0, `${name}: what it reserved is freed`);
  }
  // A conforming sender's last part is at most one part long.
  const assembler = new RemoteTransportPartAssembler(new RemoteTransportAssemblyPool());
  for (const earlier of four) assert.equal(assembler.accept(earlier, 0).state, 'partial');
  const whole = assembler.accept(part(4, 5, full), 0);
  assert.equal(whole.state, 'complete');
  assert.equal(whole.bytes.byteLength, 5 * full);
});

test('a media record cut short or with an id that is not a media id is refused', () => {
  const media = (id, declared = id.byteLength) => {
    const out = new Uint8Array(2 + id.byteLength + 5);
    out[0] = REMOTE_TRANSPORT_MEDIA_TAG;
    out[1] = declared;
    out.set(id, 2);
    out.set(new TextEncoder().encode('frame'), 2 + id.byteLength);
    return out;
  };
  const ascii = (text) => new TextEncoder().encode(text);
  const read = readRemoteTransportMediaRecord(media(ascii('m1')));
  assert.equal(read.id, 'm1');
  assert.equal(new TextDecoder().decode(read.frame), 'frame');
  assert.equal(readRemoteTransportMediaRecord(media(ascii('a'.repeat(64)))).id.length, 64, 'the longest media id');
  assert.equal(readRemoteTransportMediaRecord(ascii('{"m":1}')), null, 'not a media record');
  for (const [name, record] of [
    ['no id length', new Uint8Array([REMOTE_TRANSPORT_MEDIA_TAG])],
    ['an id longer than the record', media(ascii('m1'), 200)],
    ['an empty id', media(ascii(''))],
    ['an id over the cap', media(ascii('a'.repeat(65)))],
    ['an id that is not a token', media(ascii('m 1'))],
    ['an id that is not UTF-8', media(new Uint8Array([0xff, 0xfe]))],
  ]) {
    assert.throws(
      () => readRemoteTransportMediaRecord(record),
      /remote transport: invalid media/,
      `${name} is refused`
    );
  }
});

test('a malformed media record from the PC ends the phone session instead of reaching the page', async () => {
  const s = await session(NEW_PC);
  const record = new Uint8Array(2 + 65 + 5).fill(0x61);
  record[0] = REMOTE_TRANSPORT_MEDIA_TAG;
  record[1] = 65;
  for (const raw of await s.desk.seal(record)) s.peer.receiveRelay(raw);
  await until(() => s.fatal.length > 0, 'the session end');
  assert.deepEqual(s.media, []);
});

// Attached messages: a message's one byte field crosses raw on a binary-record session.

const u32 = (value) => {
  const out = Buffer.alloc(4);
  out.writeUInt32BE(value);
  return out;
};

/** `{"id":1,"result":{"data":"AQID"}}` with its bytes attached, as `tests/it/transport_attachments.rs` holds it for the PC. */
const VECTOR_HEAD = '{"id":1,"result":{"data":""}}';
const VECTOR = Buffer.concat([
  Buffer.from([REMOTE_TRANSPORT_ATTACHED_TAG, 11]),
  Buffer.from('result.data'),
  u32(VECTOR_HEAD.length),
  Buffer.from(VECTOR_HEAD),
  Buffer.from([1, 2, 3]),
]);

test('the attached message is the same bytes the PC writes and reads', () => {
  const { records, deflate } = remoteTransportRecords({ id: 1, result: { data: new Uint8Array([1, 2, 3]) } });
  assert.deepEqual(Buffer.from(records[0]), VECTOR);
  assert.equal(deflate, false, 'the sender sees whether its bytes shrink');
  const read = readRemoteTransportMessage(new Uint8Array(VECTOR));
  assert.ok(read.result.data instanceof Uint8Array);
  assert.deepEqual({ ...read, result: { data: [...read.result.data] } }, { id: 1, result: { data: [1, 2, 3] } });
  // Without binary records the same value is the text of today.
  assert.deepEqual(splitRemoteTransportPayload({ id: 1, result: { data: new Uint8Array([1, 2, 3]) } }, 1), [
    { id: 1, result: { data: 'AQID' } },
  ]);
  // A message holding no bytes is the JSON of before, deflated as before.
  const plain = remoteTransportRecords({ id: 2, result: { data: 'AQID' } });
  assert.equal(new TextDecoder().decode(plain.records[0]), '{"id":2,"result":{"data":"AQID"}}');
  assert.equal(plain.deflate, true);
});

/** The replies whose bytes the PC lifts, by the call they answer, with `data` (raw or base64) in their byte field. */
const BYTE_REPLIES = [
  [
    { method: 'transfer/readRange', params: { transferId: 't1', offset: 0, length: 4, version: 'v1' } },
    (data, size) => ({ transferId: 't1', offset: 0, length: size, eof: false, version: 'v1', data }),
  ],
  [
    { method: 'projectFs/previewRange', params: { root: '/p', rel: 'a.png', offset: 0, length: 4 } },
    (data) => ({ data, mime: 'image/png', offset: 0, mtimeMs: 1.5, size: 9_000_000 }),
  ],
  [
    {
      method: 'visualize/command',
      params: { action: 'paneRange', input: { sessionId: 's', tabId: 't', rel: 'v.mp4' } },
    },
    (data) => ({ data, mime: 'video/mp4', offset: 0, mtimeMs: 2, size: 9_000_000 }),
  ],
  [
    { method: 'blob/read', params: { digest: `sha256:${'a'.repeat(64)}`, offset: 0, length: 4 } },
    (data) => ({ bytesB64: data }),
  ],
];

const PAIRS = [
  ['the new pair', NEW_PC, undefined],
  ['a new PC with an old phone', NEW_PC, false],
  ['an old PC with a new phone', OLD_PC, undefined],
];

test('each reply that carries bytes reaches the page raw on a binary-record session and as the base64 of today on a mixed pair', async () => {
  for (const [name, offer, binaryRecords] of PAIRS) {
    for (const size of [5, CHUNK]) {
      const bytes = randomBytes(size);
      for (const [index, [call, result]] of BYTE_REPLIES.entries()) {
        // A session each: this side's window takes no acknowledgement.
        const s = await session(offer, binaryRecords);
        const raw = s.client.channel.binaryRecords;
        assert.equal(raw, name === 'the new pair', name);
        const id = 30 + index;
        // The PC lifts the field only on a binary-record session (tests/it/transport_attachments.rs); otherwise it sends the text of today.
        const reply = { id, result: result(raw ? new Uint8Array(bytes) : bytes.toString('base64'), size) };
        const records = await s.desk.records(reply);
        const wire = records.reduce((sum, record) => sum + record.byteLength, 0);
        for (const record of records) s.peer.receiveRelay(record);
        await until(() => s.delivered.length === 2 || s.fatal.length > 0, `${name}: the ${call.method} reply`);
        assert.deepEqual(s.fatal, [], name);
        const got = s.delivered.at(-1);
        const field = call.method === 'blob/read' ? 'bytesB64' : 'data';
        if (raw) {
          assert.ok(got.result[field] instanceof Uint8Array, `${name}: ${call.method} hands its bytes on as they are`);
          assert.ok(Buffer.from(got.result[field]).equals(bytes), `${name}: ${call.method}`);
          assert.deepEqual(
            { ...got.result, [field]: null },
            { ...reply.result, [field]: null },
            'every other field as it was'
          );
          if (size === CHUNK) assert.ok(wire < size + 4096, `${name}: ${wire} wire bytes for ${size}`);
        } else {
          assert.deepEqual(got, reply, `${name}: ${call.method} is the reply of today`);
        }
      }
    }
  }
});

test("the phone's upload crosses raw on a binary-record session and as the base64 of today on a mixed pair", async () => {
  for (const [name, offer, binaryRecords] of PAIRS) {
    const s = await session(offer, binaryRecords);
    const bytes = randomBytes(190_000);
    const params = { digest: `sha256:${'b'.repeat(64)}`, offset: 0 };
    const sent = s.peer.send({ id: 40, method: 'blob/put', params: { ...params, bytesB64: new Uint8Array(bytes) } });
    await until(async () => {
      await s.desk.drain(s.relay.sent);
      return s.desk.apps.length === 1;
    }, `${name}: the upload`);
    await sent;
    const [got] = s.desk.apps;
    if (s.client.channel.binaryRecords) {
      assert.equal(s.desk.plaintexts[0][0], REMOTE_TRANSPORT_ATTACHED_TAG, `${name}: an attached message`);
      assert.ok(got.params.bytesB64 instanceof Uint8Array && Buffer.from(got.params.bytesB64).equals(bytes), name);
      assert.ok(
        s.desk.recordBytes < bytes.length + 512,
        `${name}: ${s.desk.recordBytes} wire bytes, not deflated base64`
      );
    } else {
      assert.deepEqual(
        got,
        { id: 40, method: 'blob/put', params: { ...params, bytesB64: bytes.toString('base64') } },
        name
      );
    }
    assert.deepEqual(s.fatal, [], name);
  }
});

test('attached text crosses deflated both ways and is read as its bytes; a picture is sent as it is', async () => {
  const text = Buffer.from(
    Array.from({ length: 6_000 }, (_, line) => `line ${line}: const value = ${line * 7};\n`).join('')
  );
  for (const [bytes, shrinks] of [
    [text, true],
    [randomBytes(text.length), false],
  ]) {
    const s = await session(NEW_PC);
    const params = { digest: `sha256:${'b'.repeat(64)}`, offset: 0, bytesB64: new Uint8Array(bytes) };
    const sent = s.peer.send({ id: 41, method: 'blob/put', params });
    await until(async () => {
      await s.desk.drain(s.relay.sent);
      return s.desk.apps.length === 1;
    }, 'the upload');
    await sent;
    assert.ok(Buffer.from(s.desk.apps[0].params.bytesB64).equals(bytes));
    if (shrinks) assert.ok(s.desk.recordBytes < bytes.length / 2, `${s.desk.recordBytes} bytes for ${bytes.length}`);
    else assert.ok(s.desk.recordBytes >= bytes.length, 'never deflated for nothing');
    // The PC deflates the reply's one record (split.rs `prepare_attached`).
    const { records } = remoteTransportRecords({ id: 42, result: { bytesB64: new Uint8Array(bytes) } });
    for (const record of await s.desk.seal(await packRelayE2EEPlaintext(records[0], shrinks)))
      s.peer.receiveRelay(record);
    await until(() => s.delivered.length === 2 || s.fatal.length > 0, 'the reply');
    assert.deepEqual(s.fatal, []);
    assert.ok(Buffer.from(s.delivered.at(-1).result.bytesB64).equals(bytes));
  }
});

/** Attached messages a conforming PC never writes, each made from `VECTOR`, as the PC's own list refuses them. */
const withHead = (head) =>
  Buffer.concat([VECTOR.subarray(0, 13), u32(Buffer.byteLength(head)), Buffer.from(head), Buffer.from([1, 2, 3])]);
const withPath = (path) =>
  Buffer.concat([Buffer.from([REMOTE_TRANSPORT_ATTACHED_TAG, path.length]), Buffer.from(path), VECTOR.subarray(13)]);
const MALFORMED = [
  ['a header cut short', VECTOR.subarray(0, 10)],
  ['no bytes', VECTOR.subarray(0, 17 + VECTOR_HEAD.length)],
  ['a head longer than the message', Buffer.concat([VECTOR.subarray(0, 13), u32(VECTOR.length), VECTOR.subarray(17)])],
  ['a path with no dot', withPath('resultdata')],
  ['a path with two dots', withPath('result.da.ta')],
  ['a path that is not a name', withPath('result.da-ta')],
  ['a path over 64 bytes', withPath(`result.${'d'.repeat(60)}`)],
  ['a head that is not JSON', withHead('{"id":1,"result":{"data":""}')],
  ['a head that is not UTF-8', Buffer.concat([VECTOR.subarray(0, 19), Buffer.from([0xff]), VECTOR.subarray(20)])],
  ['a field that is not empty', withHead('{"id":1,"result":{"data":"AA"}}')],
  ['a field that is absent', withHead('{"id":1,"result":{"other":""}}')],
  ['a member that is not an object', withHead('{"id":1,"result":""}')],
];

test('an attached message that is not one is refused', () => {
  for (const [name, message] of MALFORMED) {
    assert.throws(
      () => readRemoteTransportMessage(new Uint8Array(message)),
      /remote transport: invalid attachment/,
      name
    );
  }
});

test('a malformed attachment from the PC ends the phone session before anything reaches the page', async () => {
  for (const [name, message] of MALFORMED) {
    const s = await session(NEW_PC);
    for (const raw of await s.desk.seal(new Uint8Array(message))) s.peer.receiveRelay(raw);
    await until(() => s.fatal.length > 0, `${name}: the session end`);
    assert.equal(s.delivered.length, 1, `${name}: only e2ee-ready reached the page`);
  }
});

test('what a 2 MiB range costs the phone as base64 parts and as an attached message', {
  skip: !process.env.MIXDOG_TRANSPORT_MEASURE && 'a measurement: set MIXDOG_TRANSPORT_MEASURE=1',
}, async (t) => {
  const bytes = randomBytes(CHUNK);
  const base64 = bytes.toString('base64');
  const params = { digest: `sha256:${'c'.repeat(64)}`, offset: 0 };
  for (const raw of [false, true]) {
    const format = raw ? 'attached' : 'base64 parts';
    // Receive: a range reply's records, from the relay to the page's bytes (inflate, parse and decode for base64). The PC's
    // sealing is not timed. The fastest of three.
    const s = await session(NEW_PC);
    const received = [];
    const bridged = [];
    let wire = 0;
    for (let run = 0; run < 3; run += 1) {
      const id = 50 + run;
      const reply = {
        id,
        result: { data: raw ? new Uint8Array(bytes) : base64, mime: 'video/mp4', offset: 0, size: CHUNK },
      };
      const records = await s.desk.records(reply);
      wire = records.reduce((sum, record) => sum + record.byteLength, 0);
      const start = performance.now();
      for (const record of records) s.peer.receiveRelay(record);
      await until(() => s.delivered.at(-1)?.id === id, 'the reply');
      const delivered = performance.now() - start;
      const { data } = s.delivered.at(-1).result;
      const decoding = performance.now();
      assert.equal(rangeBytes(data).byteLength, CHUNK);
      received.push(delivered + performance.now() - decoding);
      // The native save bridge takes base64 (native-file-save.ts): the reply's own text, or the bytes encoded for it, by Node's
      // btoa (`base64Encode` where the engine has no `toBase64`: Node 22) and by a native encoder (Buffer, as `toBase64` is).
      const encoding = performance.now();
      assert.ok((typeof data === 'string' ? data : base64Encode(data)).length > CHUNK);
      const btoaDone = performance.now();
      assert.ok(
        (typeof data === 'string'
          ? data
          : Buffer.from(data.buffer, data.byteOffset, data.byteLength).toString('base64')
        ).length > CHUNK
      );
      bridged.push([delivered + btoaDone - encoding, delivered + performance.now() - btoaDone]);
      await s.desk.drain(s.relay.sent);
    }
    t.diagnostic(`phone receive, ${format}: ${wire} wire bytes, ${Math.min(...received).toFixed(1)} ms to bytes`);
    const [btoaMs, nativeMs] = [0, 1].map((at) => Math.min(...bridged.map((pair) => pair[at])).toFixed(1));
    t.diagnostic(
      `phone receive, ${format}: to the native save bridge's base64 ${btoaMs} ms (btoa), ${nativeMs} ms (native encoder)`
    );
    // Send: an upload from the client's frame to its records on the relay; for base64, the client's encoding and text and the
    // relay session's parse of it first.
    const u = await session(NEW_PC);
    const sent = [];
    for (let run = 0; run < 3; run += 1) {
      const id = 60 + run;
      const before = u.relay.sent.length;
      const start = performance.now();
      const frame = raw
        ? { id, method: 'blob/put', params: { ...params, bytesB64: bytes } }
        : JSON.parse(
            JSON.stringify({ id, method: 'blob/put', params: { ...params, bytesB64: bytes.toString('base64') } })
          );
      await u.peer.send(frame);
      sent.push(performance.now() - start);
      wire = u.relay.sent.slice(before).reduce((sum, record) => sum + record.byteLength, 0);
      await until(async () => {
        await u.desk.drain(u.relay.sent);
        return u.desk.apps.length === run + 1;
      }, 'the upload');
      await u.desk.ack(u.peer);
    }
    t.diagnostic(`phone send, ${format}: ${wire} wire bytes, ${Math.min(...sent).toFixed(1)} ms`);
  }
});
