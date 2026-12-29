// biome-ignore-all lint/style/noNonNullAssertion: test fixtures, held to the *.test.* override's rules
// The PC end of a phone's transport session over the relay, for tests: it speaks the real E2EE channel and the transport's binary
// records and controls over each relay socket the phone dials (docs/remote-transport.md §5 "Resume").
import assert from 'node:assert/strict';
import { deflateRawSync, inflateRawSync } from 'node:zlib';
import {
  acceptRelayE2EEClientHello,
  answerRelayE2EEResume,
  createRelayE2EEChallenge,
  generateRelayE2EEServerIdentity,
  packRelayE2EEPlaintext,
  RELAY_E2EE_RELAY_LANE,
  type RelayE2EEChannel,
} from '../../desktop/src/shared/remote-e2ee.ts';
import {
  decodeRemoteTransportMessage,
  encodeRemoteTransportControl,
  encodeRemoteTransportRecord,
  readRemoteTransportControl,
  readRemoteTransportMessage,
  REMOTE_TRANSPORT_PART_TAG,
  REMOTE_TRANSPORT_PING_MS,
  REMOTE_TRANSPORT_VERSION,
  REMOTE_TRANSPORT_WEB_PAGE_TAG,
  RemoteTransportAssemblyPool,
  RemoteTransportMessageAssembler,
  RemoteTransportPartAssembler,
  RemoteTransportReceiver,
  remoteTransportAck,
  remoteTransportPing,
  remoteTransportRecords,
  splitRemoteTransportPayload,
  type RemoteTransportControl,
} from '../../desktop/src/shared/remote-transport.ts';
import type { RelaySocket } from './relay-connector.ts';

/** Web Crypto calls under way. They run on the thread pool and take real time, which a test that moves the page's clock itself knows
 *  nothing of. */
let ciphering = 0;
const subtle = globalThis.crypto.subtle as unknown as Record<string, (...args: unknown[]) => Promise<unknown>>;
for (const name of [
  'decrypt',
  'deriveBits',
  'deriveKey',
  'digest',
  'encrypt',
  'exportKey',
  'generateKey',
  'importKey',
  'sign',
  'verify',
]) {
  const native = subtle[name]!.bind(subtle);
  subtle[name] = async (...args) => {
    ciphering += 1;
    try {
      return await native(...args);
    } finally {
      ciphering -= 1;
    }
  };
}

/** Compression, which Node hands to the thread pool too, done in place. */
const inPlace = (work: (bytes: Uint8Array) => Uint8Array) =>
  class {
    readonly readable: ReadableStream<Uint8Array>;
    readonly writable: WritableStream<Uint8Array>;
    constructor() {
      const chunks: Uint8Array[] = [];
      const { readable, writable } = new TransformStream<Uint8Array, Uint8Array>({
        transform: (chunk) => void chunks.push(chunk),
        flush: (controller) => controller.enqueue(new Uint8Array(work(Buffer.concat(chunks)))),
      });
      this.readable = readable;
      this.writable = writable;
    }
  };
Object.assign(globalThis, { CompressionStream: inPlace(deflateRawSync), DecompressionStream: inPlace(inflateRawSync) });

/** Settles once nothing is left to do but wait for a clock or the network: no cipher under way, and turns that started none. */
export async function settle(): Promise<void> {
  for (let idle = 0; idle < 5; ) {
    await new Promise((resolve) => setImmediate(resolve));
    idle = ciphering === 0 ? idle + 1 : 0;
  }
}

export class Socket implements RelaySocket {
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

/** What the relay wrote to one socket and the network has not carried over yet. */
interface Line {
  bytesPerSecond: number;
  readonly delayMs: number;
  readonly now: () => number;
  /** When all that is queued has crossed. */
  freeAt: number;
  pingedAt: number;
  readonly queue: Array<{ at: number; data: string | ArrayBuffer }>;
}

/** The PC end of one phone: the E2EE channel of its handshake and the transport stream, which outlive each relay socket. It
 *  opens every control the phone sends and acknowledges each record it takes. `offer`: what the PC's challenge offers; a 1.5.5 PC
 *  offers neither `resume` nor binary records, and its records are the JSON ones. `known`: the PC's identity, when a test has more
 *  than one session with it. */
export async function pc(
  offer: { resume: boolean; binaryRecords: boolean; webPage?: number },
  known?: Awaited<ReturnType<typeof generateRelayE2EEServerIdentity>>
) {
  const identity = known ?? (await generateRelayE2EEServerIdentity());
  const flags = {
    binaryFrames: 1 as const,
    transportWebrtc: 1 as const,
    ...(offer.binaryRecords ? { binaryRecords: 1 as const } : {}),
    ...(offer.resume ? { resume: 1 as const } : {}),
    ...(offer.webPage ? { webPage: offer.webPage } : {}),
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
  /** The challenge each socket's leg was handed. */
  const challenges = new Map<Socket, ReturnType<typeof createRelayE2EEChallenge> & typeof flags>();
  /** Sockets whose writes the relay no longer forwards (the leg is dying). */
  const lost = new Set<Socket>();
  /** Bytes the PC wrote to each socket. */
  const written = new Map<Socket, number>();
  const lines = new Map<Socket, Line>();
  /** Each sealed record's carrier messages, by sequence from 1. */
  const records: Uint8Array[][] = [];
  /** The leg the session is on, and whether the phone's resume ack is still to come on it: nothing goes out before that. */
  let carrying: { socket: Socket; resumed: boolean } | undefined;
  const carried = (socket: Socket): boolean => carrying?.socket === socket && carrying.resumed;
  let pinged = 0;
  const put = (socket: Socket, data: string | ArrayBuffer): void => {
    const bytes = typeof data === 'string' ? new TextEncoder().encode(data).byteLength : data.byteLength;
    written.set(socket, (written.get(socket) ?? 0) + bytes);
    const line = lines.get(socket);
    if (!line) {
      socket.onmessage?.({ data });
      return;
    }
    line.freeAt = Math.max(line.freeAt, line.now()) + (bytes / line.bytesPerSecond) * 1_000;
    line.queue.push({ at: line.freeAt + line.delayMs, data });
  };
  const putAll = (socket: Socket, messages: readonly Uint8Array[]): void => {
    for (const message of messages) put(socket, message.slice().buffer);
  };

  const fromPhone = async (socket: Socket, data: string | Uint8Array): Promise<void> => {
    if (lost.has(socket)) return;
    if (typeof data === 'string') {
      const word = JSON.parse(data);
      if (word.ping === 1 && lines.has(socket)) put(socket, '{"pong":1}');
      if (word.type === 'e2ee-hello') {
        server = await acceptRelayE2EEClientHello(identity, challenges.get(socket)!, word);
        assert.equal(server.binaryRecords, offer.binaryRecords, 'binary records are settled exactly when offered');
        carrying = { socket, resumed: true };
        await toPhone(socket, { type: 'e2ee-ready', version: 1, ...server.handshakeConfirmation() });
        return;
      }
      if (word.type === 'e2ee-resume') {
        const { challenge } = challenges.get(socket)!;
        const reply =
          answer === 'refused' || !server
            ? { type: 'e2ee-resume-refused', version: 1 }
            : answer === 'forged'
              ? { type: 'e2ee-resumed', version: 1, proof: word.proof }
              : await answerRelayE2EEResume(server, session, challenge, word);
        put(socket, JSON.stringify(reply ?? { type: 'e2ee-resume-refused', version: 1 }));
        if (reply?.type !== 'e2ee-resumed' || answer !== 'resumed') return;
        carrying = { socket, resumed: false };
        // Resumed, the PC says at once what it has: the phone sends again only what that leaves out.
        await acknowledge(socket);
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
      if (!lines.has(socket)) return;
      if (control?.t === 'repair')
        for (const sequence of control.sequences) putAll(socket, records[sequence - 1] ?? []);
      if (control?.t === 'ack' && carrying?.socket === socket && !carrying.resumed) {
        carrying.resumed = true;
        for (const record of records.slice(control.through)) putAll(socket, record);
      }
      if (control?.t === 'ping') await say(socket, { v: REMOTE_TRANSPORT_VERSION, t: 'pong', id: control.id });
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
      if (record[0] === REMOTE_TRANSPORT_WEB_PAGE_TAG) delivered.push(record);
      else if (record[0] !== REMOTE_TRANSPORT_PART_TAG) delivered.push(readRemoteTransportMessage(record));
      else {
        const result = parts.accept(record, 0);
        if (result.state === 'complete') delivered.push(readRemoteTransportMessage(result.bytes));
      }
    }
    if (through !== before) await acknowledge(socket);
  };
  const say = async (socket: Socket, message: RemoteTransportControl): Promise<void> => {
    const control = encodeRemoteTransportControl(await server!.sealControl(message, RELAY_E2EE_RELAY_LANE));
    if (!lost.has(socket)) put(socket, control.slice().buffer);
  };
  const acknowledge = (socket: Socket): Promise<void> => say(socket, remoteTransportAck(through));

  /** Sends one message as this session's records (bytes: one record as it is); only its first `reach` carrier messages (or the carrier messages of its first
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
      const { records, deflate } =
        value instanceof Uint8Array ? { records: [value], deflate: true } : remoteTransportRecords(value);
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
    for (const [index, end] of ends.entries()) records.push(messages.slice(ends[index - 1] ?? 0, end));
    const away = lines.has(socket) && !carried(socket);
    const count = away ? 0 : typeof reach === 'number' ? reach : (ends[reach.records - 1] ?? 0);
    putAll(socket, messages.slice(0, count));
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
      challenges.set(socket, challenge);
      if (!session) session = challenge.challenge;
      socket.onopen?.();
      put(socket, JSON.stringify(challenge));
    },
    send: toPhone,
    /** One control message of the session's, on the relay lane of `socket`. */
    say,
    session: () => session,
    /** What the phone writes on `socket` from now on never reaches the PC, nor anything the PC writes back. */
    lose(socket: Socket): void {
      lost.add(socket);
    },
    /** From now on what the relay writes to `socket` crosses a line of `bytesPerSecond`, in order, each message arriving `delayMs`
     *  after all its bytes were sent; the relay's pong waits its turn like the rest. On such a leg the PC pings every 2 s and,
     *  once the phone's resume ack came, sends again what that ack leaves out, as the real one does. */
    pace(socket: Socket, bytesPerSecond: number, now: () => number, delayMs = 0): void {
      const line = lines.get(socket);
      if (line) line.bytesPerSecond = bytesPerSecond;
      else lines.set(socket, { bytesPerSecond, delayMs, now, freeAt: 0, pingedAt: now(), queue: [] });
    },
    /** Hands over what has crossed the paced lines by now. */
    async flow(): Promise<void> {
      for (const [socket, line] of lines) {
        if (lost.has(socket)) continue;
        while (line.queue[0] && line.queue[0].at <= line.now()) {
          const { data } = line.queue.shift()!;
          socket.onmessage?.({ data });
        }
        const live = carrying?.socket === socket && socket.closes.length === 0;
        if (!live || line.now() - line.pingedAt < REMOTE_TRANSPORT_PING_MS) continue;
        line.pingedAt = line.now();
        await say(socket, remoteTransportPing(++pinged, carried(socket) ? records.length : 0));
      }
    },
    /** The leg the session is on. */
    leg: (): Socket => carrying!.socket,
    /** Whether the phone took the session up on `socket`. */
    carried,
    /** Writes the `index`th message's records again (a retransmission of what the phone has not acknowledged). */
    resend(socket: Socket, index: number): void {
      putAll(socket, sentMessages[index] ?? []);
    },
    /** Writes only the `nth` carrier message of the `index`th message: one frame of a line that takes its time over each. */
    carry(socket: Socket, index: number, nth: number): void {
      put(socket, sentMessages[index]![nth]!.slice().buffer);
    },
    /** Carrier messages of the `index`th message. */
    records: (index: number) => sentMessages[index]?.length ?? 0,
    /** Messages the PC sent so far, `e2ee-ready` included. */
    sent: () => sentMessages.length,
    written: (socket: Socket) => written.get(socket) ?? 0,
    settled: () => inbound,
  };
}

/** A list whose length can be awaited: a test waits for what it expects to arrive, not for a number of turns. */
export function counted<T>() {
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
