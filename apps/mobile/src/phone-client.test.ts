// Fold (lifecycle-remote §9 test 6): the phone client over the E2EE relay connector — on the plain relay lane and on the
// upgraded MXT transport — folds a thread exactly as the same client does over the mock transport the conformance suite uses.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import {
  connect,
  MockNetwork,
  sessionReducer,
  sessionStateOf,
  type ProtocolClient,
  type SessionFold,
} from '../../../packages/protocol-client/src/index.ts';
import {
  acceptRelayE2EEClientHello,
  createRelayE2EEChallenge,
  generateRelayE2EEServerIdentity,
  relayE2EEPairingMaterial,
  type RelayE2EEChannel,
} from '../../desktop/src/shared/remote-e2ee.ts';
import {
  decodeRemoteTransportMessage,
  encodeRemoteTransportRecord,
  RemoteTransportAssemblyPool,
  RemoteTransportMessageAssembler,
  RemoteTransportReceiver,
  RemoteTransportSender,
  splitRemoteTransportPayload,
} from '../../desktop/src/shared/remote-transport.ts';
import { connectPhone } from './phone-client.ts';
import { REMOTE_TOOL_OUTPUT_DISPLAY } from '../../desktop/src/shared/remote-tool-output-display.ts';
import type { PhoneConnection } from './phone-status.ts';
import type { RelaySocket } from './relay-connector.ts';
const conformance = new URL('../../../packages/protocol-client/conformance/', import.meta.url);
const options = JSON.parse(readFileSync(new URL('options.json', conformance), 'utf8'));

const thread = {
  id: 't1',
  preview: '',
  title: 'T',
  updatedAt: 1,
  messageCount: 0,
  cwd: '/w',
  classification: {},
  projectPath: null,
};
const feed = (seq: number) => ({ id: 't1', epoch: 'e1', seq });
const message = (seq: number, id: string, type: string, extra: object) => ({
  method: 'item/completed',
  params: { item: { type, id, ...extra } },
  feed: feed(seq),
});

/** The core's side of one connection: initialize, then a thread resume with a snapshot and two items. */
async function serve(next: () => Promise<any>, send: (frame: unknown) => Promise<void> | void): Promise<void> {
  const init = await next();
  assert.equal(init.method, 'initialize');
  await send({ id: init.id, result: options.initializeResult });
  assert.equal((await next()).method, 'initialized');
  const resume = await next();
  assert.equal(resume.method, 'thread/resume');
  await sendResumed(resume.id, send);
}

/** The answer to a thread resume: its snapshot and two items. */
async function sendResumed(id: unknown, send: (frame: unknown) => Promise<void> | void): Promise<void> {
  await send({
    id,
    result: { thread, subscription: { id: 'sub', mode: 'snapshot', epoch: 'e1', startSeq: 11 } },
  });
  await send({ method: 'thread/snapshot', params: { thread, items: [], state: { title: 'T' } }, feed: feed(10) });
  await send(message(11, 'u1', 'userMessage', { content: [{ type: 'text', text: 'hello' }] }));
  await send(message(12, 'a1', 'agentMessage', { text: 'hi there' }));
}

async function settle(): Promise<void> {
  for (let i = 0; i < 30; i++) await new Promise((r) => setImmediate(r));
}

/** Resolves once `client` has folded thread `threadId` up to feed position `seq`. */
function foldedThrough(client: ProtocolClient<SessionFold>, threadId: string, seq: number): Promise<void> {
  return new Promise((resolve) => {
    const reached = () => (client.store.thread(threadId)?.feed.seq ?? -1) >= seq;
    if (reached()) return resolve();
    const off = client.store.subscribe(() => {
      if (!reached()) return;
      off();
      resolve();
    });
  });
}

/** `hear` passed as a callback; `happened` resolves at its first call whose arguments pass `passes`. */
function signal<A extends unknown[]>(passes: (...args: A) => boolean = () => true) {
  let resolve!: () => void;
  const happened = new Promise<void>((r) => (resolve = r));
  return {
    happened,
    hear: (...args: A) => {
      if (passes(...args)) resolve();
    },
  };
}

type Identity = Awaited<ReturnType<typeof generateRelayE2EEServerIdentity>>;

/** A relay socket whose far end is the desktop leg: it challenges, verifies the hello, sends `e2ee-ready`. With `transport` it
 *  offers the MXT transport and speaks records both ways, as the core's carrier does over the relay lane. */
function relayPair(identity: Identity, transport: boolean) {
  const inbox: any[] = [];
  let waiter: ((v: any) => void) | undefined;
  let server: RelayE2EEChannel | undefined;
  const challenge = {
    ...createRelayE2EEChallenge(),
    ...(transport ? { binaryFrames: 1 as const, transportWebrtc: 1 as const } : {}),
  };
  const sender = new RemoteTransportSender();
  const receiver = new RemoteTransportReceiver();
  const assembler = new RemoteTransportMessageAssembler(new RemoteTransportAssemblyPool());
  let fragment = 0;
  let inbound: Promise<void> = Promise.resolve();
  const closes: Array<[number, string]> = [];
  const firstClose = signal();
  const hellos: any[] = [];
  const push = (value: any) => {
    if (waiter) {
      const w = waiter;
      waiter = undefined;
      w(value);
    } else inbox.push(value);
  };
  const toPhone = async (value: unknown) => {
    if (!transport) {
      ws.onmessage!({ data: await server!.encryptJson(value) });
      return;
    }
    for (const part of splitRemoteTransportPayload(value as never, ++fragment)) {
      const box = await server!.encryptBinary(part);
      sender.push(box);
      for (const record of encodeRemoteTransportRecord(box)) {
        ws.onmessage!({ data: record.buffer.slice(record.byteOffset, record.byteOffset + record.byteLength) });
      }
    }
  };
  const fromPhone = async (data: string | Uint8Array) => {
    if (!server) {
      const hello = JSON.parse(String(data));
      hellos.push(hello);
      server = await acceptRelayE2EEClientHello(identity, challenge, hello);
      await toPhone({ type: 'e2ee-ready', version: 1, ...server.handshakeConfirmation() });
      return;
    }
    if (!transport) return push(await server.decryptJson(JSON.parse(String(data))));
    const decoded = decodeRemoteTransportMessage(data);
    if (decoded.kind === 'control') return;
    receiver.accept(decoded, 0);
    for (let next = receiver.next(); next; next = receiver.next()) {
      const value = await server.decryptJson(next.box);
      receiver.commit(next.sequence, 0);
      const result = assembler.accept(value, 0);
      if (result.state === 'complete') push(result.payload);
    }
  };
  const ws: RelaySocket = {
    binaryType: '',
    bufferedAmount: 0,
    onopen: null,
    onmessage: null,
    onclose: null,
    onerror: null,
    // One record at a time, as the carrier reads them: receiver.next() hands out the head box until it is committed.
    send: (data) => {
      inbound = inbound.then(() => fromPhone(data));
    },
    close: (code = 1000, reason = '') => {
      closes.push([code, reason]);
      firstClose.hear();
    },
  };
  const start = () =>
    queueMicrotask(() => {
      ws.onopen?.();
      ws.onmessage!({ data: JSON.stringify(challenge) });
    });
  return {
    ws,
    start,
    closes,
    /** The phone's first close of this socket. */
    closed: firstClose.happened,
    hellos,
    next: () => (inbox.length ? Promise.resolve(inbox.shift()) : new Promise<any>((r) => (waiter = r))),
    send: toPhone,
  };
}

async function referenceState(): Promise<{ client: ProtocolClient<SessionFold>; state: unknown }> {
  const net = new MockNetwork();
  const pending = connect<SessionFold>({
    target: { id: 'local' },
    connector: net,
    clientInfo: options.clientInfo,
    capabilities: options.capabilities,
    threadReducer: sessionReducer,
    clock: { sleep: () => Promise.resolve() },
    random: () => 0.5,
    newOpId: () => 'op',
  });
  const conn = await net.accept();
  const served = serve(
    async () => JSON.parse(await conn.nextSent()),
    (f) => conn.serverSend(f)
  );
  const client = await pending;
  const resumed = client.resumeThread('t1', { lastItems: 50 });
  await served;
  await resumed;
  await foldedThrough(client, 't1', 12);
  return { client, state: sessionStateOf(client, 't1') };
}

for (const transport of [false, true]) {
  test(`phone client folds a thread like the plain transport (${transport ? 'MXT transport' : 'relay lane'})`, async () => {
    const reference = await referenceState();
    const identity = await generateRelayE2EEServerIdentity();
    const far = relayPair(identity, transport);
    const states: PhoneConnection[] = [];
    const served = serve(far.next, far.send);
    far.start();
    const phone = await connectPhone({
      deviceId: 'dev',
      version: options.clientInfo.version,
      pairing: () => relayE2EEPairingMaterial(identity),
      socketUrl: () => 'wss://relay.invalid/d/dev',
      createSocket: () => far.ws,
      webrtc: {
        createPeer: () => {
          throw new Error('no direct path in this test');
        },
        visible: () => true,
        log: () => {},
      },
      random: () => 0.5,
      onConnection: (c) => states.push(c),
    });
    const resumed = phone.client.resumeThread('t1', { lastItems: 50 });
    await served;
    await resumed;
    // `served` resolves once the last frame is handed to the socket; the phone still decrypts it on the crypto thread pool.
    await foldedThrough(phone.client, 't1', 12);

    assert.equal(far.hellos[0].transportWebrtc, transport ? 1 : undefined);
    const state = sessionStateOf(phone.client, 't1') as { items: unknown[] };
    assert.deepEqual(state, reference.state);
    assert.equal(state.items.length, 2);
    assert.deepEqual(
      states.map((s) => s.state),
      ['connecting', 'connected']
    );
    await phone.client.close();
    await reference.client.close();
  });
}

test('a revoked pairing is terminal: reported, closed, no retry', async () => {
  const identity = await generateRelayE2EEServerIdentity();
  const far = relayPair(identity, false);
  const states: PhoneConnection[] = [];
  const result = connectPhone({
    deviceId: 'dev',
    version: options.clientInfo.version,
    pairing: () => relayE2EEPairingMaterial(identity),
    socketUrl: () => 'wss://relay.invalid/d/dev',
    createSocket: () => far.ws,
    random: () => 0.5,
    onConnection: (c) => states.push(c),
  });
  queueMicrotask(() => far.ws.onclose!({ code: 4003, reason: 'revoked' }));
  await assert.rejects(result);
  assert.deepEqual(
    states.map((s) => s.state),
    ['connecting', 'pairing-lost']
  );
});

/** A phone (device keys on when `keyed`) whose relay ends its first attempt before ready with `code` and `reason`: the states it
 *  showed once it dialed a second time (the attempt was transient), or once it settled on a terminal state. */
async function firstAttemptEndedWith(code: number, reason: string, keyed: boolean) {
  const identity = await generateRelayE2EEServerIdentity();
  const far = relayPair(identity, false);
  const states: PhoneConnection[] = [];
  const controller = new AbortController();
  let dials = 0;
  const redialed = signal();
  const result = connectPhone({
    deviceId: 'dev',
    version: options.clientInfo.version,
    pairing: () => relayE2EEPairingMaterial(identity),
    ...(keyed ? { deviceKeysOffered: async () => false } : {}),
    socketUrl: () => 'wss://relay.invalid/d/dev',
    createSocket: () => {
      dials += 1;
      if (dials === 1) queueMicrotask(() => far.ws.onclose!({ code, reason }));
      else redialed.hear();
      return far.ws;
    },
    random: () => 0.5,
    signal: controller.signal,
    onConnection: (c) => states.push(c),
  });
  const settled = result.then(
    () => 'connected',
    () => 'ended'
  );
  const outcome = await Promise.race([redialed.happened.then(() => 'redialed'), settled]);
  controller.abort();
  await settled;
  return { outcome, states };
}

test('with device keys off a close naming another device, a withheld or an unavailable key keeps the pairing and redials, as 1.5.5', async () => {
  for (const [code, reason] of [
    [4004, "another device took this device's place"],
    [4004, 'device key withheld'],
    [1002, 'device key withheld'],
    [4004, 'device key unavailable'],
    [1002, 'device key unavailable'],
  ] as const) {
    const { outcome, states } = await firstAttemptEndedWith(code, reason, false);
    assert.equal(outcome, 'redialed', `${code} ${reason}`);
    assert.deepEqual(
      states.filter((state) => state.state === 'pairing-lost' || state.state === 'update-required'),
      [],
      `${code} ${reason}: no pairing lost, no reload asked for`
    );
  }
});

test('with device keys on a relay close worded as the page’s own withheld or unavailable key is no reason to stop', async () => {
  for (const reason of ['device key withheld', 'device key unavailable']) {
    const { outcome, states } = await firstAttemptEndedWith(1002, reason, true);
    assert.equal(outcome, 'redialed', reason);
    assert.equal(
      states.some((state) => state.state === 'update-required'),
      false,
      reason
    );
  }
});

test('with device keys on, a device whose place another device took is told so, not only that its pairing ended', async () => {
  const identity = await generateRelayE2EEServerIdentity();
  const far = relayPair(identity, false);
  const states: PhoneConnection[] = [];
  const result = connectPhone({
    deviceId: 'dev',
    version: options.clientInfo.version,
    pairing: () => relayE2EEPairingMaterial(identity),
    deviceKeysOffered: async () => false,
    socketUrl: () => 'wss://relay.invalid/d/dev',
    createSocket: () => far.ws,
    random: () => 0.5,
    onConnection: (c) => states.push(c),
  });
  queueMicrotask(() => far.ws.onclose!({ code: 4004, reason: "another device took this device's place" }));
  await assert.rejects(result);
  assert.deepEqual(states, [{ state: 'connecting' }, { state: 'pairing-lost', taken: true }]);
});

test('a pairing whose PC offered device keys stops at a challenge without the offer and asks for a reload', async () => {
  const identity = await generateRelayE2EEServerIdentity();
  const far = relayPair(identity, false);
  const states: PhoneConnection[] = [];
  const result = connectPhone({
    deviceId: 'dev',
    version: options.clientInfo.version,
    pairing: () => relayE2EEPairingMaterial(identity),
    deviceKeysOffered: async () => true,
    socketUrl: () => 'wss://relay.invalid/d/dev',
    createSocket: () => far.ws,
    random: () => 0.5,
    onConnection: (c) => states.push(c),
  });
  far.start();
  const outcome = await result.then(
    (phone) => {
      void phone.client.close();
      return 'connected';
    },
    () => 'refused'
  );
  assert.equal(outcome, 'refused');
  assert.equal(far.hellos.length, 0, 'no hello without the key');
  assert.deepEqual(states, [{ state: 'connecting' }, { state: 'update-required', reason: 'deviceKeyWithheld' }]);
});

test('with device keys off a phone answers a challenge without the offer and connects, presenting no key', async () => {
  const identity = await generateRelayE2EEServerIdentity();
  const far = relayPair(identity, false);
  const states: PhoneConnection[] = [];
  const served = serve(far.next, far.send);
  far.start();
  const phone = await connectPhone({
    deviceId: 'dev',
    version: options.clientInfo.version,
    pairing: () => relayE2EEPairingMaterial(identity),
    socketUrl: () => 'wss://relay.invalid/d/dev',
    createSocket: () => far.ws,
    random: () => 0.5,
    onConnection: (c) => states.push(c),
  });
  const resumed = phone.client.resumeThread('t1', { lastItems: 50 });
  await served;
  await resumed;
  assert.equal(far.hellos.length, 1);
  assert.equal(far.hellos[0].devicePublicKey, undefined, 'no key presented');
  assert.equal(
    states.some((state) => state.state === 'update-required'),
    false,
    'no reload asked for'
  );
  await phone.client.close();
});

test('a pairing whose record cannot be read stops and asks for a reload instead of redialing without end', async () => {
  const identity = await generateRelayE2EEServerIdentity();
  const far = relayPair(identity, false);
  const states: PhoneConnection[] = [];
  const result = connectPhone({
    deviceId: 'dev',
    version: options.clientInfo.version,
    pairing: () => relayE2EEPairingMaterial(identity),
    deviceKeysOffered: () => Promise.reject(new Error('IndexedDB is unavailable')),
    socketUrl: () => 'wss://relay.invalid/d/dev',
    createSocket: () => far.ws,
    random: () => 0.5,
    onConnection: (c) => states.push(c),
  });
  far.start();
  const outcome = await result.then(
    (phone) => {
      void phone.client.close();
      return 'connected';
    },
    () => 'refused'
  );
  assert.equal(outcome, 'refused');
  assert.equal(far.hellos.length, 0, 'no hello it could not stand behind');
  assert.deepEqual(states, [{ state: 'connecting' }, { state: 'update-required', reason: 'deviceKeyUnavailable' }]);
});

test('initialize refusal preserves which side is out of date without retrying', async () => {
  const identity = await generateRelayE2EEServerIdentity();
  for (const reason of ['clientOutdated', 'serverOutdated'] as const) {
    const far = relayPair(identity, false);
    const states: PhoneConnection[] = [];
    const result = connectPhone({
      deviceId: 'dev',
      version: '2.0.0',
      pairing: () => relayE2EEPairingMaterial(identity),
      socketUrl: () => 'wss://relay.invalid/d/dev',
      createSocket: () => far.ws,
      onConnection: (state) => states.push(state),
    });
    const rejected = assert.rejects(result, { message: 'versionRefused' });
    far.start();
    const init = await far.next();
    assert.equal(init.method, 'initialize');
    assert.deepEqual(
      init.params.capabilities.toolOutput,
      REMOTE_TOOL_OUTPUT_DISPLAY,
      'the phone says what it shows of a tool output'
    );
    assert.equal(
      init.params.capabilities.approvalsInbox,
      true,
      'the phone is offered approvals of conversations it has not opened, as a desktop window is'
    );
    assert.equal(init.params.capabilities.sectionPatches, true, 'the phone folds a list told as its changed rows');
    const serverVersion = reason === 'clientOutdated' ? '3.0.0' : '1.0.0';
    await far.send({
      id: init.id,
      error: {
        code: -32600,
        message: 'Version refused',
        data: { reason, clientVersion: '2.0.0', serverVersion },
      },
    });
    await rejected;
    assert.deepEqual(states, [{ state: 'connecting' }, { state: 'update-required', reason, serverVersion }]);
  }
});

test('a close 4002 is the relay saying the PC is offline: reconnecting, never a terminal state', async () => {
  const identity = await generateRelayE2EEServerIdentity();
  const far = relayPair(identity, false);
  const states: PhoneConnection[] = [];
  const reconnecting = signal((c: PhoneConnection) => c.state === 'reconnecting');
  const served = serve(far.next, far.send);
  far.start();
  const phone = await connectPhone({
    deviceId: 'dev',
    version: options.clientInfo.version,
    pairing: () => relayE2EEPairingMaterial(identity),
    socketUrl: () => 'wss://relay.invalid/d/dev',
    createSocket: () => far.ws,
    random: () => 0.5,
    onConnection: (c) => {
      states.push(c);
      reconnecting.hear(c);
    },
  });
  const resumed = phone.client.resumeThread('t1', { lastItems: 50 });
  await served;
  await resumed;
  far.ws.onclose!({ code: 4002, reason: 'version' });
  await reconnecting.happened;
  assert.deepEqual(
    states.map((s) => s.state),
    ['connecting', 'connected', 'reconnecting']
  );
  assert.equal(phone.client.status.state, 'reconnecting');
  await phone.client.close();
});

test("a frame still sealing when its socket ends rejects its claim; the next connection's frame settles its own", async () => {
  const identity = await generateRelayE2EEServerIdentity();
  const legs = [relayPair(identity, false), relayPair(identity, false)];
  let made = 0;
  const served = [serve(legs[0].next, legs[0].send), serve(legs[1].next, legs[1].send)];
  legs[0].start();
  const phone = await connectPhone({
    deviceId: 'dev',
    version: options.clientInfo.version,
    pairing: () => relayE2EEPairingMaterial(identity),
    socketUrl: () => 'wss://relay.invalid/d/dev',
    createSocket: () => {
      const leg = legs[made++];
      if (made === 2) leg.start();
      return leg.ws;
    },
    random: () => 0,
    onConnection: () => undefined,
  });
  await Promise.all([phone.client.resumeThread('t1', { lastItems: 50 }), served[0]]);

  // The next encryption on this page (the phone's frame; the test's far end is idle) waits until released: the frame is being sealed.
  const subtle = globalThis.crypto.subtle;
  const original = subtle.encrypt.bind(subtle);
  let release!: () => void;
  const gate = new Promise<void>((resolve) => (release = resolve));
  let sealed: Promise<unknown> = Promise.resolve();
  let holdNext = true;
  let sealing!: () => void;
  const sealStarted = new Promise<void>((resolve) => (sealing = resolve));
  Object.defineProperty(subtle, 'encrypt', {
    configurable: true,
    writable: true,
    value: (...args: Parameters<typeof original>) => {
      if (!holdNext) return original(...args);
      holdNext = false;
      sealing();
      sealed = gate.then(() => original(...args));
      return sealed;
    },
  });
  try {
    const states = new Promise<void>((resolve) => {
      const off = phone.client.on((event) => {
        if (event.type === 'status' && event.status.state === 'reconnecting') {
          off();
          resolve();
        }
      });
    });
    // The claim receives a promise; wrapped, so resolving the test's own promise does not wait for it.
    const dead = new Promise<{ sent: Promise<void> }>((resolve) => {
      void phone.client.call('thread/list', {} as never, { sent: (sent) => resolve({ sent }) }).catch(() => undefined);
    });
    const deadFrame = (await dead).sent;
    let deadSettled: 'left' | 'rejected' | null = null;
    deadFrame.then(
      () => (deadSettled = 'left'),
      () => (deadSettled = 'rejected')
    );
    // The frame is mid-seal, not merely queued: only then does the socket end.
    await sealStarted;
    legs[0].ws.onclose!({ code: 1006, reason: '' });
    await states;
    release();
    await sealed;
    // One macrotask: everything the sealing's continuation queued has run, so a settle that was going to happen has happened.
    await new Promise<void>((resolve) => setImmediate(resolve));
    assert.equal(
      deadSettled,
      'rejected',
      "the dead leg's frame never leaves, so its claim is rejected, never left pending or resolved"
    );

    await served[1];
    const live = new Promise<{ sent: Promise<void> }>((resolve) => {
      void phone.client.call('thread/list', {} as never, { sent: (sent) => resolve({ sent }) }).catch(() => undefined);
    });
    await (await live).sent;
  } finally {
    Object.defineProperty(subtle, 'encrypt', { configurable: true, writable: true, value: original });
    await phone.client.close();
  }
});

/** A socket the relay refuses at once (the PC is offline): its dial ends before ready. */
const refusedSocket = (): RelaySocket => {
  const ws: RelaySocket = {
    binaryType: '',
    bufferedAmount: 0,
    onopen: null,
    onmessage: null,
    onclose: null,
    onerror: null,
    send: () => {},
    close: () => {},
  };
  queueMicrotask(() => ws.onclose!({ code: 4002, reason: 'offline' }));
  return ws;
};

test('a hidden page does not redial; the wake that brings it back does', async () => {
  let visible = false;
  let made = 0;
  let link: { wake(): boolean } | undefined;
  const dialed = signal();
  const identity = await generateRelayE2EEServerIdentity();
  const controller = new AbortController();
  const pending = connectPhone({
    deviceId: 'dev',
    version: options.clientInfo.version,
    pairing: () => relayE2EEPairingMaterial(identity),
    socketUrl: () => 'wss://relay.invalid/d/dev',
    createSocket: () => {
      made++;
      dialed.hear();
      return refusedSocket();
    },
    visible: () => visible,
    random: () => 0,
    signal: controller.signal,
    onConnection: () => undefined,
    linked: (l) => {
      link = l;
    },
  });
  pending.catch(() => undefined);
  await settle();
  assert.equal(made, 0, 'a hidden page opens no socket');
  await new Promise((r) => setTimeout(r, 50));
  assert.equal(made, 0);
  visible = true;
  link!.wake();
  await dialed.happened;
  assert.ok(made >= 1, 'the foreground wake dials');
  controller.abort();
  visible = false;
});

test('a relay frame-too-large notice reaches the page with its size and ceiling', async () => {
  const identity = await generateRelayE2EEServerIdentity();
  const far = relayPair(identity, false);
  const served = serve(far.next, far.send);
  far.start();
  const hints: Array<Record<string, unknown>> = [];
  let hinted!: () => void;
  const hintedOnce = new Promise<void>((resolve) => {
    hinted = resolve;
  });
  const phone = await connectPhone({
    deviceId: 'dev',
    version: options.clientInfo.version,
    pairing: () => relayE2EEPairingMaterial(identity),
    socketUrl: () => 'wss://relay.invalid/d/dev',
    createSocket: () => far.ws,
    random: () => 0.5,
    onConnection: () => undefined,
    resyncHint: (word) => {
      hints.push({ ...word });
      hinted();
    },
  });
  await Promise.all([phone.client.resumeThread('t1', { lastItems: 50 }), served]);
  far.ws.onmessage!({
    data: JSON.stringify({ resync: 1, error: 'frame-too-large', bytes: 2_000_000, limit: 1_000_000 }),
  });
  // The notice queues behind frames still decrypting on the crypto thread pool, so no tick count bounds its arrival.
  await hintedOnce;
  assert.deepEqual(hints, [{ resync: 1, error: 'frame-too-large', bytes: 2_000_000, limit: 1_000_000 }]);
  await phone.client.close();
});

test('forced wake and post-hidden wake recycle an unready stuck dial immediately, while plain wake leaves a healthy dial alone', async () => {
  const identity = await generateRelayE2EEServerIdentity();
  const sockets: Array<{ ws: RelaySocket; closes: unknown[][]; sent: unknown[] }> = [];
  const closeInfos: Array<{ code: number; reason: string; quiet: boolean }> = [];
  const redialIns: number[] = [];
  let dialed: (() => void) | undefined;
  const waitDial = (n: number) =>
    sockets.length >= n ? Promise.resolve() : new Promise<void>((resolve) => (dialed = resolve));
  let link: { hidden(): void; wake(options?: { force?: boolean }): boolean } | undefined;
  const controller = new AbortController();
  const pending = connectPhone({
    deviceId: 'dev',
    version: options.clientInfo.version,
    pairing: () => relayE2EEPairingMaterial(identity),
    socketUrl: () => 'wss://relay.invalid/d/dev',
    createSocket: () => {
      const closes: unknown[][] = [];
      const sent: unknown[] = [];
      const ws: RelaySocket = {
        binaryType: '',
        bufferedAmount: 0,
        onopen: null,
        onmessage: null,
        onclose: null,
        onerror: null,
        send: (data) => void sent.push(data),
        close: (...args: unknown[]) => void closes.push(args),
      };
      sockets.push({ ws, closes, sent });
      dialed?.();
      dialed = undefined;
      return ws;
    },
    signal: controller.signal,
    onConnection: () => undefined,
    onClose: (code, reason, info) => void closeInfos.push({ code, reason, quiet: info.quiet }),
    redialIn: (ms) => void redialIns.push(ms),
    linked: (l) => {
      link = l;
    },
  });
  pending.catch(() => undefined);
  try {
    await waitDial(1);
    assert.equal(link!.wake(), false, 'plain wake leaves a healthy never-hidden dial alone');
    assert.deepEqual(sockets[0].sent, [], 'nothing to probe while the socket is still opening');
    assert.deepEqual(sockets[0].closes, []);
    assert.equal(sockets.length, 1);

    // Going hidden marks the in-flight dial unproven: returning to foreground recycles it silently at once.
    link!.hidden();
    assert.equal(link!.wake(), false);
    assert.deepEqual(sockets[0].closes, [[4000, 'wake dial restarted']]);
    assert.equal(closeInfos.at(-1)?.quiet, true);
    await waitDial(2);
    assert.deepEqual(redialIns, [], 'silent dial restart opens a fresh socket with no backoff');

    // A fresh dial that was never hidden stays untouched by plain wake, but force recycles it immediately.
    assert.equal(link!.wake(), false);
    assert.deepEqual(sockets[1].closes, []);
    assert.equal(sockets.length, 2);

    assert.equal(link!.wake({ force: true }), false);
    assert.deepEqual(sockets[1].closes, [[4000, 'wake dial restarted']]);
    assert.equal(closeInfos.at(-1)?.quiet, true);
    await waitDial(3);
    assert.deepEqual(redialIns, []);
  } finally {
    controller.abort();
  }
});

test('a hide clears an in-flight wake probe so pre-hide traffic cannot certify a dead link after resume', async (t) => {
  const identity = await generateRelayE2EEServerIdentity();
  const far = relayPair(identity, false);
  const served = serve(far.next, far.send);
  far.start();
  let mono = 1_000;
  let probeAnswered = 0;
  const phone = await connectPhone({
    deviceId: 'dev',
    version: options.clientInfo.version,
    pairing: () => relayE2EEPairingMaterial(identity),
    socketUrl: () => 'wss://relay.invalid/d/dev',
    createSocket: () => far.ws,
    now: () => mono,
    random: () => 0.5,
    onConnection: () => undefined,
    probeAnswered: () => {
      probeAnswered += 1;
    },
  });
  await Promise.all([phone.client.resumeThread('t1', { lastItems: 50 }), served]);
  await foldedThrough(phone.client, 't1', 12);

  let pings = 0;
  const originalSend = far.ws.send;
  far.ws.send = (data) => {
    if (data === '{"ping":1}') {
      pings += 1;
      return;
    }
    originalSend(data);
  };
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: Date.now() });
  try {
    // First wake arms a probe; traffic arrives 1,200 ms later (past WAKE_TRAFFIC_PROOF_MS) before the page hides.
    assert.equal(phone.link.wake(), true);
    assert.equal(pings, 1);

    mono += 1_200;
    t.mock.timers.tick(1_200);
    await far.send(message(13, 'a2', 'agentMessage', { text: 'pre-hide' }));
    await foldedThrough(phone.client, 't1', 13);

    phone.link.hidden();
    mono += 200;
    t.mock.timers.tick(200);

    // Resuming before the old deadline must send a fresh ping rather than reusing the pre-hide timer.
    assert.equal(phone.link.wake(), true);
    assert.equal(pings, 2);

    // Past the old 2,500 ms deadline: pre-hide traffic must not certify the link.
    mono += 1_100;
    t.mock.timers.tick(1_100);
    assert.equal(probeAnswered, 0);
    assert.deepEqual(far.closes, []);

    // With no post-resume traffic, the fresh 2,500 ms probe expires and closes the dead link.
    mono += 1_400;
    t.mock.timers.tick(1_400);
    assert.equal(probeAnswered, 0);
    assert.deepEqual(far.closes.at(0), [4000, 'wake probe unanswered']);
  } finally {
    t.mock.timers.reset();
    await phone.client.close();
  }
});

test('a backward Date.now() jump across hide/resume cannot make pre-hide traffic certify a dead link', async (t) => {
  const identity = await generateRelayE2EEServerIdentity();
  const far = relayPair(identity, false);
  const served = serve(far.next, far.send);
  far.start();
  let probeAnswered = 0;
  const phone = await connectPhone({
    deviceId: 'dev',
    version: options.clientInfo.version,
    pairing: () => relayE2EEPairingMaterial(identity),
    socketUrl: () => 'wss://relay.invalid/d/dev',
    createSocket: () => far.ws,
    random: () => 0.5,
    onConnection: () => undefined,
    probeAnswered: () => {
      probeAnswered += 1;
    },
  });
  await Promise.all([phone.client.resumeThread('t1', { lastItems: 50 }), served]);
  await foldedThrough(phone.client, 't1', 12);

  let pings = 0;
  const originalSend = far.ws.send;
  far.ws.send = (data) => {
    if (data === '{"ping":1}') {
      pings += 1;
      return;
    }
    originalSend(data);
  };
  const startWall = Date.now();
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: startWall });
  try {
    // Receive pre-hide traffic at the higher wall-clock timestamp.
    await far.send(message(13, 'a2', 'agentMessage', { text: 'pre-hide' }));
    await foldedThrough(phone.client, 't1', 13);

    // Hide, step the wall clock backward by 60 s, then resume with no post-resume traffic.
    phone.link.hidden();
    t.mock.timers.setTime(startWall - 60_000);
    assert.ok(Date.now() < startWall - 10_000);

    assert.equal(phone.link.wake(), true);
    assert.equal(pings, 1);

    t.mock.timers.tick(2_500);
    assert.equal(probeAnswered, 0, 'pre-hide traffic must not certify a dead link after a backward clock jump');
    assert.deepEqual(far.closes.at(0), [4000, 'wake probe unanswered']);
  } finally {
    t.mock.timers.reset();
    await phone.client.close();
  }
});

test('a pre-hide pong delayed behind an async decrypt cannot certify a dead link after resume', async (t) => {
  const identity = await generateRelayE2EEServerIdentity();
  const far = relayPair(identity, false);
  const served = serve(far.next, far.send);
  far.start();
  let probeAnswered = 0;
  const phone = await connectPhone({
    deviceId: 'dev',
    version: options.clientInfo.version,
    pairing: () => relayE2EEPairingMaterial(identity),
    socketUrl: () => 'wss://relay.invalid/d/dev',
    createSocket: () => far.ws,
    random: () => 0.5,
    onConnection: () => undefined,
    probeAnswered: () => {
      probeAnswered += 1;
    },
  });
  await Promise.all([phone.client.resumeThread('t1', { lastItems: 50 }), served]);
  await foldedThrough(phone.client, 't1', 12);

  let pings = 0;
  const originalSend = far.ws.send;
  far.ws.send = (data) => {
    if (data === '{"ping":1}') {
      pings += 1;
      return;
    }
    originalSend(data);
  };
  const subtle = globalThis.crypto.subtle;
  const originalDecrypt = subtle.decrypt.bind(subtle);
  let releaseDecrypt!: () => void;
  const decryptGate = new Promise<void>((resolve) => (releaseDecrypt = resolve));
  let decrypting!: () => void;
  const decryptStarted = new Promise<void>((resolve) => (decrypting = resolve));
  let holdNext = true;
  Object.defineProperty(subtle, 'decrypt', {
    configurable: true,
    writable: true,
    value: (...args: Parameters<typeof originalDecrypt>) => {
      if (!holdNext) return originalDecrypt(...args);
      holdNext = false;
      decrypting();
      return decryptGate.then(() => originalDecrypt(...args));
    },
  });
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: Date.now() });
  try {
    assert.equal(phone.link.wake(), true);
    assert.equal(pings, 1);

    // An encrypted frame blocks the inbound queue while a pre-hide pong arrives behind it.
    await far.send(message(13, 'a2', 'agentMessage', { text: 'pre-hide' }));
    await decryptStarted;
    far.ws.onmessage!({ data: JSON.stringify({ pong: 1 }) });

    // Page hides and resumes before the blocked decrypt finishes: a fresh probe starts.
    phone.link.hidden();
    t.mock.timers.tick(100);
    assert.equal(phone.link.wake(), true);
    assert.equal(pings, 2);

    // The pre-hide decrypt finishes and the queued pre-hide pong now reaches clearWord().
    releaseDecrypt();
    await foldedThrough(phone.client, 't1', 13);
    await settle();
    assert.equal(probeAnswered, 0, 'queued pre-hide pong must not satisfy the post-resume probe');
    assert.deepEqual(far.closes, []);

    // With no post-resume pong or traffic, the fresh deadline expires and closes the dead link.
    t.mock.timers.tick(2_500);
    assert.equal(probeAnswered, 0);
    assert.deepEqual(far.closes.at(0), [4000, 'wake probe unanswered']);
  } finally {
    Object.defineProperty(subtle, 'decrypt', { configurable: true, writable: true, value: originalDecrypt });
    t.mock.timers.reset();
    await phone.client.close();
  }
});

test('the relay reads only the category of a close, never the feed or the error behind it', async () => {
  const identity = await generateRelayE2EEServerIdentity();
  const far = relayPair(identity, false);
  const served = serve(far.next, far.send);
  far.start();
  const phone = await connectPhone({
    deviceId: 'dev',
    version: options.clientInfo.version,
    pairing: () => relayE2EEPairingMaterial(identity),
    socketUrl: () => 'wss://relay.invalid/d/dev',
    createSocket: () => far.ws,
    random: () => 0.5,
    onConnection: () => undefined,
  });
  await Promise.all([phone.client.resumeThread('t1', { lastItems: 50 }), served]);
  // Seq 20 after 12: a feed gap, which the library names with the feed's id.
  await far.send(message(20, 'a2', 'agentMessage', { text: 'later' }));
  await far.closed;
  assert.deepEqual(far.closes.at(0), [4000, 'feed gap']);
  await phone.client.close();
});
