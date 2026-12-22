// A kept transport session taken up on the phone's next relay leg (docs/remote-transport.md §5 "Resume"): the PC end here
// speaks the real E2EE channel and the transport's binary records and controls over each relay socket the phone dials.
import assert from 'node:assert/strict';
import test from 'node:test';
import type { TransportSink, TransportWriter } from '../../../packages/protocol-client/src/index.ts';
import {
  acceptRelayE2EEClientHello,
  answerRelayE2EEResume,
  createRelayE2EEChallenge,
  generateRelayE2EEServerIdentity,
  packRelayE2EEPlaintext,
  relayE2EEPairingMaterial,
  RELAY_E2EE_RELAY_LANE,
  type RelayE2EEChannel,
} from '../../desktop/src/shared/remote-e2ee.ts';
import {
  decodeRemoteTransportMessage,
  encodeRemoteTransportControl,
  encodeRemoteTransportRecord,
  readRemoteTransportControl,
  readRemoteTransportMessage,
  REMOTE_TRANSPORT_PART_BYTES,
  REMOTE_TRANSPORT_PART_TAG,
  RemoteTransportAssemblyPool,
  RemoteTransportMessageAssembler,
  RemoteTransportPartAssembler,
  RemoteTransportReceiver,
  remoteTransportAck,
  remoteTransportRecords,
  splitRemoteTransportPayload,
  type RemoteTransportControl,
} from '../../desktop/src/shared/remote-transport.ts';
import { createRelayConnector, type RelayConnectorDeps, type RelaySocket } from './relay-connector.ts';
import { RelaySession, type ConnectorState } from './relay-session.ts';

async function settle(): Promise<void> {
  for (let i = 0; i < 40; i++) await new Promise((r) => setImmediate(r));
}

class Socket implements RelaySocket {
  binaryType = '';
  bufferedAmount = 0;
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: unknown }) => void) | null = null;
  onclose: ((event: { code: number; reason: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  readonly sent: Array<string | Uint8Array> = [];
  readonly closes: Array<[number | undefined, string | undefined]> = [];
  private ended: () => void = () => {};
  /** Settles once the phone closed this socket. */
  readonly closing = new Promise<void>((resolve) => {
    this.ended = resolve;
  });
  constructor(private readonly far: (socket: Socket, data: string | Uint8Array) => void) {}
  send(data: string | Uint8Array): void {
    this.sent.push(data);
    this.far(this, data);
  }
  close(code?: number, reason?: string): void {
    this.closes.push([code, reason]);
    this.ended();
  }
  /** Bytes the phone wrote, strings by their UTF-8 length. */
  bytes(): number {
    return this.sent.reduce(
      (n, d) => n + (typeof d === 'string' ? new TextEncoder().encode(d).byteLength : d.byteLength),
      0
    );
  }
  words(): Array<Record<string, unknown>> {
    return this.sent.filter((d): d is string => typeof d === 'string').map((d) => JSON.parse(d));
  }
}

type Answer = 'resumed' | 'refused' | 'forged';

/** The PC end of one phone: the E2EE channel of its handshake and the transport stream, which outlive each relay socket. It
 *  opens every control the phone sends and acknowledges each record it takes. `offer`: what the PC's challenge offers; a 1.5.5 PC
 *  offers neither `resume` nor binary records, and its records are the JSON ones. */
async function pc(offer: { resume: boolean; binaryRecords: boolean }) {
  const identity = await generateRelayE2EEServerIdentity();
  const flags = {
    binaryFrames: 1 as const,
    transportWebrtc: 1 as const,
    ...(offer.binaryRecords ? { binaryRecords: 1 as const } : {}),
    ...(offer.resume ? { resume: 1 as const } : {}),
  };
  let server: RelayE2EEChannel | undefined;
  let session = '';
  let fragment = 0;
  const receiver = new RemoteTransportReceiver();
  const parts = new RemoteTransportPartAssembler(new RemoteTransportAssemblyPool());
  const assembler = new RemoteTransportMessageAssembler(new RemoteTransportAssemblyPool());
  /** The carrier messages of each message the PC sent, in order. */
  const sentMessages: Uint8Array[][] = [];
  const delivered = counted<unknown>();
  const controls: RemoteTransportControl[] = [];
  let through = 0;
  let answer: Answer = 'resumed';
  let inbound: Promise<void> = Promise.resolve();
  const challenges = new Map<Socket, string>();
  /** Sockets whose writes the relay no longer forwards (the leg is dying). */
  const lost = new Set<Socket>();
  /** Bytes the PC wrote to each socket. */
  const written = new Map<Socket, number>();
  const put = (socket: Socket, data: string | ArrayBuffer): void => {
    const bytes = typeof data === 'string' ? new TextEncoder().encode(data).byteLength : data.byteLength;
    written.set(socket, (written.get(socket) ?? 0) + bytes);
    socket.onmessage?.({ data });
  };

  const fromPhone = async (socket: Socket, data: string | Uint8Array): Promise<void> => {
    if (lost.has(socket)) return;
    if (typeof data === 'string') {
      const word = JSON.parse(data);
      if (word.type === 'e2ee-hello') {
        server = await acceptRelayE2EEClientHello(identity, { ...createChallengeOf(socket), ...flags }, word);
        assert.equal(server.binaryRecords, offer.binaryRecords, 'binary records are settled exactly when offered');
        await toPhone(socket, { type: 'e2ee-ready', version: 1, ...server.handshakeConfirmation() });
        return;
      }
      if (word.type === 'e2ee-resume') {
        const challenge = challenges.get(socket) ?? '';
        const reply =
          answer === 'refused' || !server
            ? { type: 'e2ee-resume-refused', version: 1 }
            : answer === 'forged'
              ? { type: 'e2ee-resumed', version: 1, proof: word.proof }
              : await answerRelayE2EEResume(server, session, challenge, word);
        put(socket, JSON.stringify(reply ?? { type: 'e2ee-resume-refused', version: 1 }));
        // Resumed, the PC says at once what it has: the phone sends again only what that leaves out.
        if (reply?.type === 'e2ee-resumed' && answer === 'resumed') await acknowledge(socket);
      }
      return;
    }
    const decoded = decodeRemoteTransportMessage(data);
    if (decoded.kind === 'control') {
      const control = readRemoteTransportControl(
        await server!.openControl(decoded.box, RELAY_E2EE_RELAY_LANE),
        'client'
      );
      if (control) controls.push(control);
      return;
    }
    receiver.accept(decoded, 0);
    const before = through;
    for (let next = receiver.next(); next; next = receiver.next()) {
      if (!offer.binaryRecords) {
        const value = await server!.decryptJson(next.box);
        receiver.commit(next.sequence, 0);
        through = next.sequence;
        const result = assembler.accept(value, 0);
        if (result.state === 'complete') delivered.push(result.payload);
        continue;
      }
      const record = await server!.decryptRecord(next.box);
      receiver.commit(next.sequence, 0);
      through = next.sequence;
      if (record[0] !== REMOTE_TRANSPORT_PART_TAG) delivered.push(readRemoteTransportMessage(record));
      else {
        const result = parts.accept(record, 0);
        if (result.state === 'complete') delivered.push(readRemoteTransportMessage(result.bytes));
      }
    }
    if (through !== before) await acknowledge(socket);
  };
  const acknowledge = async (socket: Socket): Promise<void> => {
    const ack = encodeRemoteTransportControl(
      await server!.sealControl(remoteTransportAck(through), RELAY_E2EE_RELAY_LANE)
    );
    if (!lost.has(socket)) put(socket, ack.slice().buffer);
  };
  const issued = new Map<Socket, ReturnType<typeof createRelayE2EEChallenge>>();
  const createChallengeOf = (socket: Socket) => issued.get(socket)!;

  /** Sends one message as this session's records; only its first `reach` carrier messages (or the carrier messages of its first
   *  `reach.records` records) reach `socket` (the rest are lost). */
  const toPhone = async (
    socket: Socket,
    value: unknown,
    reach: number | { records: number } = Number.POSITIVE_INFINITY
  ): Promise<void> => {
    const messages: Uint8Array[] = [];
    /** The carrier messages through the end of each record. */
    const ends: number[] = [];
    if (!offer.binaryRecords) {
      for (const part of splitRemoteTransportPayload(value as never, ++fragment)) {
        messages.push(...encodeRemoteTransportRecord(await server!.encryptBinary(part)));
        ends.push(messages.length);
      }
    } else {
      const { records, deflate } = remoteTransportRecords(value);
      for (const record of records) {
        messages.push(
          ...encodeRemoteTransportRecord(
            await server!.encryptPacked(await packRelayE2EEPlaintext(record, deflate && server!.compressionEnabled))
          )
        );
        ends.push(messages.length);
      }
    }
    sentMessages.push(messages);
    const count = typeof reach === 'number' ? reach : (ends[reach.records - 1] ?? 0);
    for (const message of messages.slice(0, count)) put(socket, message.slice().buffer);
  };

  return {
    identity,
    delivered: delivered.items,
    /** Settles once `n` of the phone's messages reached the PC. */
    received: delivered.reach,
    controls,
    answer: (value: Answer) => {
      answer = value;
    },
    socket: () =>
      new Socket((socket, data) => {
        inbound = inbound.then(() => fromPhone(socket, data));
      }),
    /** The relay hands the phone this leg's challenge. */
    challenge(socket: Socket): void {
      const challenge = { ...createRelayE2EEChallenge(), ...flags };
      issued.set(socket, challenge);
      challenges.set(socket, challenge.challenge);
      if (!session) session = challenge.challenge;
      socket.onopen?.();
      put(socket, JSON.stringify(challenge));
    },
    send: toPhone,
    /** What the phone writes on `socket` from now on never reaches the PC, nor anything the PC writes back. */
    lose(socket: Socket): void {
      lost.add(socket);
    },
    /** Writes the `index`th message's records again (a retransmission of what the phone has not acknowledged). */
    resend(socket: Socket, index: number): void {
      for (const message of sentMessages[index] ?? []) put(socket, message.slice().buffer);
    },
    /** Carrier messages of the `index`th message. */
    records: (index: number) => sentMessages[index]?.length ?? 0,
    written: (socket: Socket) => written.get(socket) ?? 0,
    settled: () => inbound,
  };
}

/** A list whose length can be awaited: a test waits for what it expects to arrive, not for a number of turns. */
function counted<T>() {
  const items: T[] = [];
  const waiters: Array<{ n: number; resolve: () => void }> = [];
  return {
    items,
    push(item: T): void {
      items.push(item);
      for (const waiter of waiters.filter((w) => items.length >= w.n)) {
        waiters.splice(waiters.indexOf(waiter), 1);
        waiter.resolve();
      }
    },
    reach: (n: number): Promise<void> =>
      items.length >= n ? Promise.resolve() : new Promise((resolve) => waiters.push({ n, resolve })),
  };
}

/** A phone session over the sockets `sockets` hands out in turn, recording what it delivers and how it ends. */
function phone(far: Awaited<ReturnType<typeof pc>>, sockets: Socket[]) {
  const state: ConnectorState = { active: null, current: null, parked: null };
  const messages = counted<unknown>();
  /** What the session said each message took on the wire. */
  const sizes: Array<number | undefined> = [];
  const closed: Array<{ code: number; reason: string }> = [];
  const sinkClosed = counted<{ code: number; reason: string }>();
  const resumes = counted<number>();
  const legs: string[] = [];
  let dials = 0;
  const deps: RelayConnectorDeps = {
    pairing: () => relayE2EEPairingMaterial(far.identity),
    socketUrl: () => 'wss://relay.invalid/d/dev',
    createSocket: () => {
      dials += 1;
      const next = sockets[dials];
      if (!next) throw new Error('no socket');
      return next;
    },
    closed: (code, reason) => closed.push({ code, reason }),
    kept: () => legs.push('held'),
    resumed: () => {
      legs.push('resumed');
      resumes.push(performance.now());
    },
    webrtc: {
      createPeer: () => {
        throw new Error('no direct path in this test');
      },
      visible: () => true,
      log: () => {},
    },
  };
  const ready = new Promise<TransportWriter>((resolve, reject) => {
    new RelaySession({
      state,
      deps,
      ws: sockets[0]!,
      url: 'wss://relay.invalid/d/dev',
      pairing: relayE2EEPairingMaterial(far.identity),
      reuse: null,
      sink: {
        frame: () => assert.fail('a parsed value is handed over as it is'),
        message: (value, bytes) => {
          sizes.push(bytes);
          messages.push(value);
        },
        closed: (code, reason) => sinkClosed.push({ code, reason }),
      },
      resolve,
      reject,
    });
  });
  return {
    state,
    ready,
    legs,
    messages: messages.items,
    sizes,
    /** Settles once `n` messages reached the client. */
    received: messages.reach,
    closed,
    sinkClosed: sinkClosed.items,
    /** Settles once the client sink saw the session close. */
    sinkEnded: () => sinkClosed.reach(1),
    resumed: () => resumes.items.length,
    /** Settles once the session was taken up on a new leg. */
    taken: (count = 1) => resumes.reach(count),
    resumedAt: () => resumes.items[0] ?? 0,
    dials: () => dials,
  };
}

const request = (id: number) => JSON.stringify({ id, method: 'thread/list', params: {} });

/** The bytes of the records among what the phone `sent`, the transport's framing included. */
const boxes = (sent: ReadonlyArray<string | Uint8Array>): number =>
  sent.reduce((sum, data) => {
    const message = typeof data === 'string' ? null : decodeRemoteTransportMessage(data);
    return sum + (message && message.kind !== 'control' ? (data as Uint8Array).byteLength : 0);
  }, 0);

test('the session tells the client what each message took on the wire, and names each leg that carries it', async (t) => {
  for (const binaryRecords of [true, false]) {
    const far = await pc({ resume: binaryRecords, binaryRecords });
    const first = far.socket();
    const second = far.socket();
    const me = phone(far, [first, second]);
    far.challenge(first);
    const writer = await me.ready;
    t.after(() => writer.close(1000, 'done'));

    // A message of one record and one of several.
    const text = 'request served in 12 ms\n'.repeat(60_000);
    const small = { id: 1, result: { text: 'x' } };
    const before = far.written(first);
    await far.send(first, small);
    await far.send(first, { id: 2, result: { text } });
    await me.received(2);
    const carried = far.written(first) - before;
    const [one, many] = me.sizes as [number, number];
    assert.ok(one > 0 && one < 200, `${one}`);
    assert.ok(many > text.length);
    assert.ok(Math.abs(one + many - carried) < carried * 0.05, `${one} + ${many} of ${carried}`);

    const up = first.sent.length;
    const wire: number[] = [];
    writer.sendValue?.(
      { id: 3, method: 'blob/put', params: { bytesB64: crypto.getRandomValues(new Uint8Array(60_000)) } },
      undefined,
      (bytes) => wire.push(bytes)
    );
    await far.received(1);
    const sent = boxes(first.sent.slice(up));
    assert.equal(wire.length, 1);
    assert.ok(wire[0]! >= 60_000 && Math.abs(wire[0]! - sent) < 400, `${wire[0]} of ${sent}`);

    if (!binaryRecords) continue;
    const leg = writer.link?.();
    assert.equal(writer.link?.(), leg, 'one leg, one name');
    first.onclose?.({ code: 1006, reason: '' });
    far.challenge(second);
    await me.taken();
    assert.notEqual(writer.link?.(), leg, 'the kept session goes on over another leg');
  }
});

test('each foreground leg loss holds the session again before the next resume', async (t) => {
  const far = await pc({ resume: true, binaryRecords: true });
  const first = far.socket();
  const second = far.socket();
  const third = far.socket();
  const me = phone(far, [first, second, third]);
  far.challenge(first);
  const writer = await me.ready;
  t.after(() => writer.close(1000, 'done'));
  first.onclose?.({ code: 1006, reason: '' });
  assert.deepEqual(me.legs, ['held']);
  far.challenge(second);
  await me.taken();
  second.onclose?.({ code: 1006, reason: '' });
  assert.deepEqual(me.legs, ['held', 'resumed', 'held']);
  far.challenge(third);
  await me.taken(2);
  await far.send(third, { method: 'item/completed', params: { n: 3 } });
  await me.received(1);
  assert.deepEqual(me.legs, ['held', 'resumed', 'held', 'resumed']);
});

test('a lost leg of a resumable session is taken up on the next leg with one proof: no hello, no close, each message once', async (t) => {
  const far = await pc({ resume: true, binaryRecords: true });
  const first = far.socket();
  const second = far.socket();
  const me = phone(far, [first, second]);
  const dialedAt = performance.now();
  far.challenge(first);
  const writer = await me.ready;
  const handshake = {
    ms: performance.now() - dialedAt,
    up: first.bytes(),
    down: far.written(first),
    words: first.sent.length,
  };
  await far.send(first, { method: 'item/completed', params: { n: 1 } });
  writer.send(request(1));
  await me.received(1);
  await far.received(1);
  await handled(far, writer);
  assert.deepEqual(me.messages, [{ method: 'item/completed', params: { n: 1 } }]);
  assert.deepEqual(far.delivered, [JSON.parse(request(1))]);
  const fullBytes = first.bytes();

  // The network drops the leg: the client sees nothing, the next leg is dialed at once, and a send waits in the stream.
  first.onclose?.({ code: 1006, reason: '' });
  writer.send(request(2));
  await settle();
  assert.equal(me.dials(), 1, 'the next leg was dialed');
  assert.deepEqual([me.closed, me.sinkClosed], [[], []], 'the client saw no close');
  assert.equal(second.sent.length, 0, 'nothing goes on a leg before the PC proved the session');

  const redialedAt = performance.now();
  far.challenge(second);
  await me.taken();
  await far.settled();
  assert.equal(me.resumed(), 1);
  const proof = second.sent.filter((d): d is string => typeof d === 'string');
  const resume = {
    ms: me.resumedAt() - redialedAt,
    up: proof.reduce((n, d) => n + new TextEncoder().encode(d).byteLength, 0),
    down: far.written(second),
    words: proof.length,
  };
  // The E2EE leg alone: a full handshake is followed by the client's initialize, subscriptions and snapshots, a resume by nothing.
  t.diagnostic(`full handshake: ${JSON.stringify(handshake)}; resume: ${JSON.stringify(resume)}`);
  assert.ok(
    resume.up + resume.down < handshake.up + handshake.down,
    'the resume costs less than the handshake it replaces'
  );
  const words = second.words();
  assert.deepEqual(
    words.map((w) => w.type),
    ['e2ee-resume'],
    'one proof, no hello'
  );
  // The PC retransmits what the phone already has, then what it sent during the gap.
  far.resend(second, 1);
  await far.send(second, { method: 'item/completed', params: { n: 2 } });
  await me.received(2);
  await far.received(2);
  await handled(far, writer);
  assert.deepEqual(me.messages, [
    { method: 'item/completed', params: { n: 1 } },
    { method: 'item/completed', params: { n: 2 } },
  ]);
  assert.deepEqual(far.delivered, [JSON.parse(request(1)), JSON.parse(request(2))], 'the send of the gap arrived once');
  const resumeWord = typeof second.sent[0] === 'string' ? new TextEncoder().encode(second.sent[0]).byteLength : 0;
  assert.ok(
    resumeWord < 400,
    `the resume costs one small word (${resumeWord} bytes; the handshake leg wrote ${fullBytes})`
  );
  writer.close(1000, 'done');
});

test('an older PC that offers no resume: the lost leg ends the session as before', async () => {
  // A 1.5.5 PC: the transport, with neither the resume nor binary records.
  const far = await pc({ resume: false, binaryRecords: false });
  const first = far.socket();
  const me = phone(far, [first]);
  far.challenge(first);
  await me.ready;
  first.onclose?.({ code: 1006, reason: '' });
  await settle();
  assert.equal(me.dials(), 0, 'no resume dial');
  assert.deepEqual(me.sinkClosed, [{ code: 1006, reason: '' }], 'the client reconnects as it always did');
});

test('a resume the PC refuses (past its window, or it restarted) hands the leg over for a full handshake', async () => {
  const far = await pc({ resume: true, binaryRecords: true });
  const first = far.socket();
  const second = far.socket();
  const me = phone(far, [first, second]);
  far.challenge(first);
  await me.ready;
  first.onclose?.({ code: 1006, reason: '' });
  far.answer('refused');
  far.challenge(second);
  await me.sinkEnded();
  await far.settled();
  assert.equal(me.resumed(), 0);
  assert.equal(me.sinkClosed.length, 1, 'the session ends and the client reconnects');
  assert.equal(me.state.parked?.ws, second, 'the leg waits for the next connection');
  assert.equal(me.state.parked?.inbox.length, 1, 'with its challenge, answered by a full hello');
  assert.ok(!second.sent.some((d) => typeof d !== 'string'), 'no record went on the refused leg');
});

test('an answer that does not prove the session (a relay replaying the phone its own proof) takes nothing up', async () => {
  const far = await pc({ resume: true, binaryRecords: true });
  const first = far.socket();
  const second = far.socket();
  const me = phone(far, [first, second]);
  far.challenge(first);
  const writer = await me.ready;
  first.onclose?.({ code: 1006, reason: '' });
  writer.send(request(2));
  far.answer('forged');
  far.challenge(second);
  await me.sinkEnded();
  await far.settled();
  assert.equal(me.resumed(), 0);
  assert.equal(me.sinkClosed.length, 1, 'the session ends');
  assert.equal(me.state.parked, null, 'the unproven leg is not handed over');
  assert.ok(second.closes.length > 0, 'and is closed');
  assert.ok(!second.sent.some((d) => typeof d !== 'string'), 'no record of the session went on it');
});

/** The application records (not controls) the phone wrote on `socket`. */
const appRecords = (socket: Socket): number =>
  socket.sent.filter((d) => typeof d !== 'string' && decodeRemoteTransportMessage(d).kind !== 'control').length;

/** Writes `text` and settles once its frame left the phone. */
function sent(writer: TransportWriter, text: string): Promise<void> {
  let left: Promise<void> | undefined;
  writer.send(text, (receipt) => {
    left = receipt;
  });
  assert.ok(left, 'a request is told when it left');
  return left;
}

/** Until the PC and the phone have handled all that reached them. */
async function handled(far: Awaited<ReturnType<typeof pc>>, writer: TransportWriter): Promise<void> {
  await far.settled();
  await writer.settled?.();
}

test('a record the dying leg lost is sent again on the resumed leg, once; one the PC acknowledged is not', async () => {
  const far = await pc({ resume: true, binaryRecords: true });
  const first = far.socket();
  const second = far.socket();
  const me = phone(far, [first, second]);
  far.challenge(first);
  const writer = await me.ready;
  writer.send(request(1));
  await far.received(1);
  await handled(far, writer);
  assert.deepEqual(far.delivered, [JSON.parse(request(1))], 'request 1 arrived and was acknowledged');

  // The leg dies with request 2 written to it: the relay never forwards it, and then the socket ends.
  far.lose(first);
  await sent(writer, request(2));
  await handled(far, writer);
  assert.equal(appRecords(first), 2, 'request 2 left on the dying leg');
  assert.deepEqual(far.delivered, [JSON.parse(request(1))], 'and was lost');
  first.onclose?.({ code: 1006, reason: '' });
  far.challenge(second);
  await me.taken();
  await far.received(2);
  await handled(far, writer);
  assert.deepEqual([me.closed, me.sinkClosed], [[], []], 'the client saw no close');
  assert.deepEqual(far.delivered, [JSON.parse(request(1)), JSON.parse(request(2))], 'the lost record arrived, once');
  assert.equal(appRecords(second), 1, 'only the unacknowledged record was sent again');
  writer.close(1000, 'done');
});

test('a large message cut off mid-assembly by the lost leg is completed on the resumed leg and delivered once', async () => {
  const far = await pc({ resume: true, binaryRecords: true });
  const first = far.socket();
  const second = far.socket();
  const me = phone(far, [first, second]);
  far.challenge(first);
  const writer = await me.ready;
  // Over one record's plaintext (1 MiB): sent as binary parts, which the phone's part assembler gathers.
  const large = { method: 'item/completed', params: { text: 'x'.repeat(5 * REMOTE_TRANSPORT_PART_BYTES) } };
  const { records } = remoteTransportRecords(large);
  assert.ok(records.length > 2, `the message spans more binary parts (${records.length}) than arrive`);
  assert.ok(
    records.every((record) => record[0] === REMOTE_TRANSPORT_PART_TAG),
    'each record is a binary part'
  );
  // Only its first two parts reach the phone before the leg dies: the part assembler holds them, partly filled.
  await far.send(first, large, { records: 2 });
  await handled(far, writer);
  assert.deepEqual(me.messages, [], 'nothing delivered from a message still assembling');
  first.onclose?.({ code: 1006, reason: '' });
  far.challenge(second);
  await me.taken();
  // The PC sends again what the phone has not acknowledged: the whole message, the parts it has included.
  far.resend(second, 1);
  await me.received(1);
  await handled(far, writer);
  assert.deepEqual(me.messages, [large], 'the message assembled across both legs, once');
  assert.deepEqual(me.sinkClosed, []);
  writer.close(1000, 'done');
});

for (const code of [4003, 4005]) {
  test(`the PC revoking the pairing while the session is kept (${code}) ends it with that close, as 1.5.5 does`, async () => {
    const far = await pc({ resume: true, binaryRecords: true });
    const first = far.socket();
    const second = far.socket();
    const me = phone(far, [first, second]);
    far.challenge(first);
    await me.ready;
    first.onclose?.({ code: 1006, reason: '' });
    await settle();
    assert.equal(me.dials(), 1, 'the kept session dialed its next leg');
    second.onclose?.({ code, reason: 'revoked' });
    await settle();
    assert.deepEqual(me.closed, [{ code, reason: 'revoked' }], 'the classifier is told the real close');
    assert.deepEqual(me.sinkClosed, [{ code, reason: 'revoked' }]);
  });
}

test('a resume leg the network drops ends the session quietly, as a lost connection', async () => {
  const far = await pc({ resume: true, binaryRecords: true });
  const first = far.socket();
  const second = far.socket();
  const me = phone(far, [first, second]);
  far.challenge(first);
  await me.ready;
  first.onclose?.({ code: 1006, reason: '' });
  await settle();
  second.onclose?.({ code: 1006, reason: '' });
  await settle();
  assert.deepEqual(me.sinkClosed, [{ code: 1000, reason: 'resume failed' }]);
});

test('a wake that comes while the suspension is still completing ends with the kept session carried again', async () => {
  const far = await pc({ resume: true, binaryRecords: true });
  const sockets = [far.socket(), far.socket()];
  const [first, second] = sockets as [Socket, Socket];
  let visible = true;
  let dials = 0;
  const resumes = counted<number>();
  const sinkClosed: Array<{ code: number; reason: string }> = [];
  const connector = createRelayConnector({
    pairing: () => relayE2EEPairingMaterial(far.identity),
    socketUrl: () => 'wss://relay.invalid/d/dev',
    createSocket: () => {
      const next = sockets[dials++];
      if (!next) throw new Error('no socket');
      return next;
    },
    resumed: () => resumes.push(1),
    visible: () => visible,
    webrtc: {
      createPeer: () => {
        throw new Error('no direct path in this test');
      },
      visible: () => visible,
      log: () => {},
    },
  });
  const sink: TransportSink = {
    frame: () => assert.fail('a parsed value is handed over as it is'),
    message: () => {},
    closed: (code, reason) => sinkClosed.push({ code, reason }),
  };
  const opening = connector.open({} as never, sink);
  await settle();
  far.challenge(first);
  const writer = await opening;

  // The page goes to the background with a send still sealing, and comes back before the suspension that waits for it ends.
  writer.send(request(1));
  visible = false;
  connector.hidden();
  connector.suspend();
  visible = true;
  connector.wake();
  assert.equal(first.closes.length, 0, 'the suspension was still completing');
  // The suspension ends by keeping the session and closing its leg.
  await first.closing;
  assert.equal(dials, 2, 'the kept session dialed its next leg');
  far.challenge(second);
  await resumes.reach(1);
  assert.deepEqual(sinkClosed, [], 'the client saw no close');
  writer.send(request(2));
  await far.received(2);
  await handled(far, writer);
  assert.deepEqual(far.delivered, [JSON.parse(request(1)), JSON.parse(request(2))]);
  writer.close(1000, 'done');
});

test('a leg the network drops while the suspension is still completing keeps the session for the wake', async () => {
  const far = await pc({ resume: true, binaryRecords: true });
  const sockets = [far.socket(), far.socket()];
  const [first, second] = sockets as [Socket, Socket];
  let visible = true;
  let dials = 0;
  const resumes = counted<number>();
  const sinkClosed: Array<{ code: number; reason: string }> = [];
  const connector = createRelayConnector({
    pairing: () => relayE2EEPairingMaterial(far.identity),
    socketUrl: () => 'wss://relay.invalid/d/dev',
    createSocket: () => {
      const next = sockets[dials++];
      if (!next) throw new Error('no socket');
      return next;
    },
    resumed: () => resumes.push(1),
    visible: () => visible,
    webrtc: {
      createPeer: () => {
        throw new Error('no direct path in this test');
      },
      visible: () => visible,
      log: () => {},
    },
  });
  const sink: TransportSink = {
    frame: () => assert.fail('a parsed value is handed over as it is'),
    message: () => {},
    closed: (code, reason) => sinkClosed.push({ code, reason }),
  };
  const opening = connector.open({} as never, sink);
  await settle();
  far.challenge(first);
  const writer = await opening;

  // The page goes to the background with a send still sealing, and the network drops the leg before the suspension ends.
  writer.send(request(1));
  visible = false;
  connector.hidden();
  connector.suspend();
  first.onclose?.({ code: 1006, reason: '' });
  await settle();
  assert.deepEqual(sinkClosed, [], 'the suspension left the kept session alone');
  assert.equal(dials, 1, 'a hidden page dials no leg');
  visible = true;
  connector.wake();
  await settle();
  assert.equal(dials, 2, 'the wake dialed the kept session its next leg');
  far.challenge(second);
  await resumes.reach(1);
  assert.deepEqual(sinkClosed, [], 'the client saw no close');
  writer.send(request(2));
  await far.received(2);
  await handled(far, writer);
  assert.deepEqual(far.delivered, [JSON.parse(request(1)), JSON.parse(request(2))]);
  writer.close(1000, 'done');
});

test('a network change during a resume dial drops that dial and resumes on the new network at once', async () => {
  const far = await pc({ resume: true, binaryRecords: true });
  const sockets = [far.socket(), far.socket(), far.socket()];
  const [first, wifi, cellular] = sockets as [Socket, Socket, Socket];
  let dials = 0;
  const resumes = counted<number>();
  const sinkClosed: Array<{ code: number; reason: string }> = [];
  const connector = createRelayConnector({
    pairing: () => relayE2EEPairingMaterial(far.identity),
    socketUrl: () => 'wss://relay.invalid/d/dev',
    createSocket: () => {
      const next = sockets[dials++];
      if (!next) throw new Error('no socket');
      return next;
    },
    resumed: () => resumes.push(1),
    visible: () => true,
    webrtc: {
      createPeer: () => {
        throw new Error('no direct path in this test');
      },
      visible: () => true,
      log: () => {},
    },
  });
  const sink: TransportSink = {
    frame: () => assert.fail('a parsed value is handed over as it is'),
    message: () => {},
    closed: (code, reason) => sinkClosed.push({ code, reason }),
  };
  const opening = connector.open({} as never, sink);
  await settle();
  far.challenge(first);
  const writer = await opening;

  first.onclose?.({ code: 1006, reason: '' });
  await settle();
  assert.equal(dials, 2, 'the kept session is resuming on the old network');
  assert.equal(connector.wake({ force: true, recycle: 'network changed' }), false);
  assert.equal(wifi.closes.length, 1, 'the dial on the old network was dropped');
  assert.equal(dials, 3, 'the next leg was dialed at once, once');
  far.challenge(cellular);
  await resumes.reach(1);
  assert.deepEqual(sinkClosed, [], 'the client saw no close');
  writer.send(request(1));
  await far.received(1);
  await handled(far, writer);
  writer.close(1000, 'done');
});
