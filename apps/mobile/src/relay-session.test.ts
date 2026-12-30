import assert from 'node:assert/strict';
import test from 'node:test';
import type { TransportWriter } from '../../../packages/protocol-client/src/index.ts';
import {
  acceptRelayE2EEClientHello,
  createRelayE2EEChallenge,
  generateRelayE2EEServerIdentity,
  relayE2EEPairingMaterial,
} from '../../desktop/src/shared/remote-e2ee.ts';
import type { RelayConnectorDeps, RelaySocket } from './relay-connector.ts';
import { RelaySession, type ConnectorState } from './relay-session.ts';

class RelayHoldingSocket implements RelaySocket {
  binaryType = 'arraybuffer';
  bufferedAmount = 0;
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: unknown }) => void) | null = null;
  onclose: ((event: { code: number; reason: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  readonly sent: Array<string | Uint8Array> = [];
  readonly closes: Array<{ code: number | undefined; reason: string | undefined }> = [];
  private readonly sentWaiters: Array<(data: string | Uint8Array) => void> = [];

  send(data: string | Uint8Array): void {
    this.sent.push(data);
    for (const waiter of this.sentWaiters.splice(0)) waiter(data);
    if (data === '{"ping":1}') this.onmessage?.({ data: '{"pong":1}' });
  }

  waitForSend(match: (data: string | Uint8Array) => boolean): Promise<string | Uint8Array> {
    const existing = this.sent.find(match);
    if (existing !== undefined) return Promise.resolve(existing);
    return new Promise((resolve) => {
      const check = (data: string | Uint8Array): void => {
        if (match(data)) resolve(data);
        else this.sentWaiters.push(check);
      };
      this.sentWaiters.push(check);
    });
  }

  close(code?: number, reason?: string): void {
    this.closes.push({ code, reason });
  }
}

async function makeDeps(
  ws: RelaySocket,
  now: () => number,
  closed: Array<{ code: number; reason: string }>,
  onDesktopOffline?: () => void
): Promise<{
  deps: RelayConnectorDeps;
  identity: Awaited<ReturnType<typeof generateRelayE2EEServerIdentity>>;
  pairing: ReturnType<typeof relayE2EEPairingMaterial>;
}> {
  const identity = await generateRelayE2EEServerIdentity();
  const pairing = relayE2EEPairingMaterial(identity);
  return {
    identity,
    pairing,
    deps: {
      pairing: () => pairing,
      socketUrl: () => 'wss://relay.invalid/ws/device',
      createSocket: () => ws,
      now,
      ...(onDesktopOffline ? { desktopOffline: onDesktopOffline } : {}),
      closed: (code, reason) => closed.push({ code, reason }),
    },
  };
}

async function advance(
  mockTimers: { tick(ms: number): void },
  stepClock: (ms: number) => void,
  totalMs: number
): Promise<void> {
  let remaining = totalMs;
  while (remaining > 0) {
    const step = Math.min(remaining, 5_000);
    stepClock(step);
    mockTimers.tick(step);
    await Promise.resolve();
    await Promise.resolve();
    remaining -= step;
  }
}

test('unannounced socket keeps the 10 s handshake deadline to detect a dead relay or network', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  let clock = 1_000;
  const stepClock = (ms: number) => {
    clock += ms;
  };

  const ws = new RelayHoldingSocket();
  const closed: Array<{ code: number; reason: string }> = [];
  const { deps, pairing } = await makeDeps(ws, () => clock, closed);
  const state: ConnectorState = { active: null, current: null, parked: null };
  let rejected: Error | null = null;

  new RelaySession({
    state,
    deps,
    ws,
    url: 'wss://relay.test/ws',
    pairing,
    reuse: null,
    sink: { frame: () => {}, closed: () => {} },
    resolve: () => assert.fail('must not resolve without a handshake'),
    reject: (error) => {
      rejected = error;
    },
  });

  ws.onopen?.();
  await advance(t.mock.timers, stepClock, 9_999);
  assert.equal(rejected, null);

  await advance(t.mock.timers, stepClock, 1);
  assert.deepEqual(ws.closes, [{ code: 4408, reason: 'relay handshake timed out' }]);
  assert.deepEqual(closed, [{ code: 4408, reason: 'relay handshake timed out' }]);
  assert.match(String(rejected), /4408 relay handshake timed out/);
});

test('fresh socket told desktop-gone marks PC offline and waits past 45 s for 4002 with no racing 4408', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  let clock = 1_000;
  const stepClock = (ms: number) => {
    clock += ms;
  };

  const ws = new RelayHoldingSocket();
  const closed: Array<{ code: number; reason: string }> = [];
  let offlineCount = 0;
  const { deps, pairing } = await makeDeps(
    ws,
    () => clock,
    closed,
    () => {
      offlineCount += 1;
    }
  );
  const state: ConnectorState = { active: null, current: null, parked: null };
  let rejected: Error | null = null;

  new RelaySession({
    state,
    deps,
    ws,
    url: 'wss://relay.test/ws',
    pairing,
    reuse: null,
    sink: { frame: () => {}, closed: () => {} },
    resolve: () => assert.fail('must not resolve without a handshake'),
    reject: (error) => {
      rejected = error;
    },
  });

  ws.onopen?.();
  ws.onmessage?.({ data: '{"resync":"desktop-gone"}' });
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(offlineCount, 1, 'PC is shown offline as soon as the relay parks the socket');

  // Survives both the 10 s handshake window and the 45 s relay hold without a client-side 4408 racing 4002.
  await advance(t.mock.timers, stepClock, 50_000);
  assert.equal(rejected, null);
  assert.equal(ws.closes.length, 0);

  // Relay expires the hold with 4002 desktop offline.
  ws.onclose?.({ code: 4002, reason: 'desktop offline' });
  assert.deepEqual(closed, [{ code: 4002, reason: 'desktop offline' }]);
  assert.match(String(rejected), /4002 desktop offline/);
});

test('reused socket parked on desktop-gone waits without racing 4002 and re-arms 10 s deadline once challenged', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  let clock = 1_000;
  const stepClock = (ms: number) => {
    clock += ms;
  };

  const ws = new RelayHoldingSocket();
  const closed: Array<{ code: number; reason: string }> = [];
  let offlineCount = 0;
  const { deps, pairing } = await makeDeps(
    ws,
    () => clock,
    closed,
    () => {
      offlineCount += 1;
    }
  );
  const state: ConnectorState = { active: null, current: null, parked: null };
  let rejected: Error | null = null;

  new RelaySession({
    state,
    deps,
    ws,
    url: 'wss://relay.test/ws',
    pairing,
    reuse: { ws, inbox: [], offline: true },
    sink: { frame: () => {}, closed: () => {} },
    resolve: () => assert.fail('must not resolve while desktop stalls after challenge'),
    reject: (error) => {
      rejected = error;
    },
  });

  assert.equal(offlineCount, 1);
  await advance(t.mock.timers, stepClock, 30_000);
  assert.equal(rejected, null, 'parked socket waits for the returning desktop');
  assert.equal(ws.closes.length, 0);

  // Desktop returns and sends a challenge, then stalls before e2ee-ready: the 10 s handshake deadline catches it.
  const challenge = createRelayE2EEChallenge();
  const helloSent = ws.waitForSend((frame) => typeof frame === 'string' && frame.includes('e2ee-hello'));
  ws.onmessage?.({ data: JSON.stringify(challenge) });
  await helloSent;
  await advance(t.mock.timers, stepClock, 9_999);
  assert.equal(rejected, null);

  await advance(t.mock.timers, stepClock, 1);
  assert.deepEqual(ws.closes, [{ code: 4408, reason: 'relay handshake timed out' }]);
  assert.deepEqual(closed, [{ code: 4408, reason: 'relay handshake timed out' }]);
  assert.match(String(rejected), /4408 relay handshake timed out/);
});

test('a ready session parked on desktop-gone marks parked.offline so takeover waits for return and completes', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  let clock = 1_000;
  const stepClock = (ms: number) => {
    clock += ms;
  };

  const ws = new RelayHoldingSocket();
  const closed: Array<{ code: number; reason: string }> = [];
  let offlineCount = 0;
  const { deps, identity, pairing } = await makeDeps(
    ws,
    () => clock,
    closed,
    () => {
      offlineCount += 1;
    }
  );
  const state: ConnectorState = { active: null, current: null, parked: null };

  const firstReady = new Promise<TransportWriter>((resolve, reject) => {
    new RelaySession({
      state,
      deps,
      ws,
      url: 'wss://relay.test/ws',
      pairing,
      reuse: null,
      sink: { frame: () => {}, closed: () => {} },
      resolve,
      reject,
    });
  });

  const completeHandshake = async (): Promise<void> => {
    const challenge = createRelayE2EEChallenge();
    const helloSent = ws.waitForSend((frame) => typeof frame === 'string' && frame.includes('e2ee-hello'));
    ws.onmessage?.({ data: JSON.stringify(challenge) });
    const helloRaw = await helloSent;
    assert.equal(typeof helloRaw, 'string');
    const server = await acceptRelayE2EEClientHello(identity, challenge, JSON.parse(helloRaw as string));
    const readyFrame = await server.encryptJson({
      type: 'e2ee-ready',
      version: 1,
      hostName: 'PC',
      ...server.handshakeConfirmation(),
    });
    ws.onmessage?.({ data: readyFrame });
  };

  ws.onopen?.();
  await completeHandshake();
  const firstWriter = await firstReady;

  // Desktop drops: ready session parks with offline=true and reports PC offline immediately.
  ws.onmessage?.({ data: '{"resync":"desktop-gone"}' });
  await firstWriter.settled?.();
  assert.equal(offlineCount, 1);
  assert.equal(state.parked?.offline, true);

  // Connector takes over the parked socket; PC returns 25 s later and reconnects cleanly.
  const parked = state.parked!;
  state.parked = null;
  ws.sent.length = 0;
  const secondReady = new Promise<void>((resolve, reject) => {
    new RelaySession({
      state,
      deps,
      ws: parked.ws,
      url: 'wss://relay.test/ws',
      pairing,
      reuse: parked,
      sink: { frame: () => {}, closed: () => {} },
      resolve: () => resolve(),
      reject,
    });
  });

  await advance(t.mock.timers, stepClock, 25_000);
  await completeHandshake();
  await secondReady;
  assert.equal(ws.closes.length, 0);
});

test('a frame handed over as a value leaves a session without the transport as the base64 text of today', async () => {
  const ws = new RelayHoldingSocket();
  const closed: Array<{ code: number; reason: string }> = [];
  const { deps, identity, pairing } = await makeDeps(ws, () => 1_000, closed);
  const state: ConnectorState = { active: null, current: null, parked: null };
  const ready = new Promise<TransportWriter>((resolve, reject) => {
    new RelaySession({
      state,
      deps,
      ws,
      url: 'wss://relay.test/ws',
      pairing,
      reuse: null,
      sink: { frame: () => {}, closed: () => {} },
      resolve,
      reject,
    });
  });
  ws.onopen?.();
  const challenge = createRelayE2EEChallenge();
  const helloSent = ws.waitForSend((frame) => typeof frame === 'string' && frame.includes('e2ee-hello'));
  ws.onmessage?.({ data: JSON.stringify(challenge) });
  const server = await acceptRelayE2EEClientHello(identity, challenge, JSON.parse((await helloSent) as string));
  ws.onmessage?.({
    data: await server.encryptJson({
      type: 'e2ee-ready',
      version: 1,
      hostName: 'PC',
      ...server.handshakeConfirmation(),
    }),
  });
  const writer = await ready;
  const before = ws.sent.length;
  const bytes = new Uint8Array([0, 1, 2, 250, 251, 252, 253]);
  writer.sendValue?.({ id: 7, method: 'blob/put', params: { offset: 0, bytesB64: bytes } });
  const sealed = await ws.waitForSend((frame) => ws.sent.indexOf(frame) >= before);
  assert.deepEqual(await server.decryptJson(sealed), {
    id: 7,
    method: 'blob/put',
    params: { offset: 0, bytesB64: Buffer.from(bytes).toString('base64') },
  });
  writer.close(1000, 'done');
});

test("a relay that strips the PC's transport offer from the challenge cannot lead a transport phone to a session without it", async () => {
  const ws = new RelayHoldingSocket();
  const closed: Array<{ code: number; reason: string }> = [];
  const made = await makeDeps(ws, () => 1_000, closed);
  const deps: RelayConnectorDeps = {
    ...made.deps,
    webrtc: {
      createPeer: () => {
        throw new Error('no direct path in this test');
      },
      visible: () => true,
      log: () => {},
    },
  };
  const state: ConnectorState = { active: null, current: null, parked: null };
  const outcome = new Promise<'opened' | Error>((resolve) => {
    new RelaySession({
      state,
      deps,
      ws,
      url: 'wss://relay.test/ws',
      pairing: made.pairing,
      reuse: null,
      sink: {
        frame: () => assert.fail('nothing is delivered'),
        message: () => assert.fail('nothing is delivered'),
        closed: () => {},
      },
      resolve: () => resolve('opened'),
      reject: resolve,
    });
  });
  ws.onopen?.();

  const offered = {
    ...createRelayE2EEChallenge(),
    binaryFrames: 1 as const,
    transportWebrtc: 1 as const,
    resume: 1 as const,
  };
  const seen: Record<string, unknown> = { ...offered };
  delete seen.transportWebrtc;
  const helloSent = ws.waitForSend((frame) => typeof frame === 'string' && frame.includes('e2ee-hello'));
  ws.onmessage?.({ data: JSON.stringify(seen) });
  const hello = JSON.parse((await helloSent) as string);
  assert.equal(hello.transportWebrtc, undefined, "the phone was led to an older phone's hello");
  // The PC that offered the transport takes it as an older phone's hello, and its e2ee-ready names the offer it made.
  const server = await acceptRelayE2EEClientHello(made.identity, offered, hello);
  assert.equal(server.transportEnabled, false);
  assert.equal(typeof server.handshakeConfirmation().transcript, 'string');
  ws.onmessage?.({
    data: await server.encryptJson({
      type: 'e2ee-ready',
      version: 1,
      hostName: 'PC',
      ...server.handshakeConfirmation(),
    }),
  });

  const error = await outcome;
  assert.notEqual(error, 'opened', 'the downgraded session never opened');
  assert.match(String(error), /closed before ready/);
  assert.equal(ws.closes.length, 1, 'its socket was closed');
  assert.equal(state.active, null, 'no transport peer runs');
});

/** A pairing's device key as the page keeps it: non-extractable ECDSA P-256, the raw public point in base64url. */
async function deviceKey(): Promise<{ publicKey: string; privateKey: CryptoKey }> {
  const pair = await crypto.subtle.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, false, ['sign', 'verify']);
  const raw = new Uint8Array(await crypto.subtle.exportKey('raw', pair.publicKey));
  return { publicKey: Buffer.from(raw).toString('base64url'), privateKey: pair.privateKey };
}

test('the phone presents its device key and signs its hello with it only where the PC offers device keys', async () => {
  const key = await deviceKey();
  let asked = 0;
  for (const offer of [true, false]) {
    const ws = new RelayHoldingSocket();
    const made = await makeDeps(ws, () => 1_000, []);
    const deps: RelayConnectorDeps = {
      ...made.deps,
      deviceKey: async () => {
        asked += 1;
        return key;
      },
    };
    const state: ConnectorState = { active: null, current: null, parked: null };
    const opened = new Promise<TransportWriter>((resolve, reject) => {
      new RelaySession({
        state,
        deps,
        ws,
        url: 'wss://relay.test/ws',
        pairing: made.pairing,
        reuse: null,
        sink: { frame: () => {}, closed: () => {} },
        resolve,
        reject,
      });
    });
    ws.onopen?.();
    const challenge = { ...createRelayE2EEChallenge(), ...(offer ? { deviceKey: 1 as const } : {}) };
    const helloSent = ws.waitForSend((frame) => typeof frame === 'string' && frame.includes('e2ee-hello'));
    ws.onmessage?.({ data: JSON.stringify(challenge) });
    const hello = JSON.parse((await helloSent) as string);
    const server = await acceptRelayE2EEClientHello(made.identity, challenge, hello);
    assert.equal(server.devicePublicKey, offer ? key.publicKey : null, 'the PC read the key the hello signed with');
    ws.onmessage?.({ data: await server.encryptJson({ type: 'e2ee-ready', version: 1, hostName: 'PC' }) });
    (await opened).close(1000, 'done');
  }
  assert.equal(asked, 1, 'the key is read only for a challenge that offers device keys');
});

test('a pairing with no key it can keep answers an offering PC without one, and its session opens', async () => {
  const ws = new RelayHoldingSocket();
  const made = await makeDeps(ws, () => 1_000, []);
  const deps: RelayConnectorDeps = { ...made.deps, deviceKey: async () => null };
  const state: ConnectorState = { active: null, current: null, parked: null };
  const opened = new Promise<TransportWriter>((resolve, reject) => {
    new RelaySession({
      state,
      deps,
      ws,
      url: 'wss://relay.test/ws',
      pairing: made.pairing,
      reuse: null,
      sink: { frame: () => {}, closed: () => {} },
      resolve,
      reject,
    });
  });
  ws.onopen?.();
  const challenge = { ...createRelayE2EEChallenge(), deviceKey: 1 as const };
  const helloSent = ws.waitForSend((frame) => typeof frame === 'string' && frame.includes('e2ee-hello'));
  ws.onmessage?.({ data: JSON.stringify(challenge) });
  const hello = JSON.parse((await helloSent) as string);
  assert.equal(hello.devicePublicKey, undefined);
  const server = await acceptRelayE2EEClientHello(made.identity, challenge, hello);
  assert.equal(server.devicePublicKey, null);
  ws.onmessage?.({ data: await server.encryptJson({ type: 'e2ee-ready', version: 1, hostName: 'PC' }) });
  (await opened).close(1000, 'done');
});

/** A session over `ws` with `deps`: 'opened', or the error its open was refused with. */
function sessionOutcome(
  ws: RelayHoldingSocket,
  deps: RelayConnectorDeps,
  pairing: ReturnType<typeof relayE2EEPairingMaterial>
) {
  const state: ConnectorState = { active: null, current: null, parked: null };
  return new Promise<'opened' | Error>((resolve) => {
    new RelaySession({
      state,
      deps,
      ws,
      url: 'wss://relay.test/ws',
      pairing,
      reuse: null,
      sink: { frame: () => {}, closed: () => {} },
      resolve: (writer) => {
        writer.close(1000, 'done');
        resolve('opened');
      },
      reject: resolve,
    });
  });
}

test('a pairing whose PC offered device keys answers no challenge without the offer, and says the offer was withheld', async () => {
  const ws = new RelayHoldingSocket();
  const closed: Array<{ code: number; reason: string }> = [];
  const made = await makeDeps(ws, () => 1_000, closed);
  let asked = 0;
  const deps: RelayConnectorDeps = {
    ...made.deps,
    deviceKey: async () => {
      asked += 1;
      return deviceKey();
    },
    deviceKeysOffered: async () => true,
  };
  const outcome = sessionOutcome(ws, deps, made.pairing);
  ws.onopen?.();
  ws.onmessage?.({ data: JSON.stringify(createRelayE2EEChallenge()) });
  assert.notEqual(await outcome, 'opened');
  assert.equal(
    ws.sent.some((frame) => typeof frame === 'string' && frame.includes('e2ee-hello')),
    false,
    'no hello without the key'
  );
  assert.equal(asked, 0);
  assert.deepEqual(
    closed.map((close) => close.reason),
    ['device key withheld']
  );
  assert.equal(ws.closes.length, 1, 'its socket is closed');
});

test('a pairing that never saw the offer and whose keyless hello the PC refuses for want of its key is told the offer was withheld', async () => {
  const ws = new RelayHoldingSocket();
  const closed: Array<{ code: number; reason: string }> = [];
  const made = await makeDeps(ws, () => 1_000, closed);
  const outcome = sessionOutcome(ws, { ...made.deps, deviceKeysOffered: async () => false }, made.pairing);
  ws.onopen?.();
  const helloSent = ws.waitForSend((frame) => typeof frame === 'string' && frame.includes('e2ee-hello'));
  ws.onmessage?.({ data: JSON.stringify(createRelayE2EEChallenge()) });
  await helloSent;
  ws.onclose?.({ code: 4004, reason: 'this device answers with its device key' });
  assert.notEqual(await outcome, 'opened');
  assert.deepEqual(
    closed.map((close) => close.reason),
    ['device key withheld']
  );
});

test('a pairing whose key its storage could not give, refused by the PC for want of it, says so instead of redialing', async () => {
  const ws = new RelayHoldingSocket();
  const closed: Array<{ code: number; reason: string }> = [];
  const made = await makeDeps(ws, () => 1_000, closed);
  const outcome = sessionOutcome(ws, { ...made.deps, deviceKey: async () => null }, made.pairing);
  ws.onopen?.();
  const helloSent = ws.waitForSend((frame) => typeof frame === 'string' && frame.includes('e2ee-hello'));
  ws.onmessage?.({ data: JSON.stringify({ ...createRelayE2EEChallenge(), deviceKey: 1 }) });
  assert.equal(
    JSON.parse((await helloSent) as string).devicePublicKey,
    undefined,
    'the offer was seen, the key could not be read'
  );
  ws.onclose?.({ code: 4004, reason: 'this device answers with its device key' });
  assert.notEqual(await outcome, 'opened');
  assert.deepEqual(
    closed.map((close) => close.reason),
    ['device key unavailable']
  );
});

test('a pairing whose record cannot say whether its PC offered device keys ends the attempt and says so', async () => {
  const ws = new RelayHoldingSocket();
  const closed: Array<{ code: number; reason: string }> = [];
  const made = await makeDeps(ws, () => 1_000, closed);
  const deps: RelayConnectorDeps = {
    ...made.deps,
    deviceKeysOffered: () => Promise.reject(new Error('IndexedDB is unavailable')),
  };
  const outcome = sessionOutcome(ws, deps, made.pairing);
  ws.onopen?.();
  ws.onmessage?.({ data: JSON.stringify(createRelayE2EEChallenge()) });
  assert.notEqual(await outcome, 'opened');
  assert.equal(
    ws.sent.some((frame) => typeof frame === 'string' && frame.includes('e2ee-hello')),
    false,
    'no hello it cannot stand behind'
  );
  assert.deepEqual(
    closed.map((close) => close.reason),
    ['device key unavailable']
  );
});

test('with device keys off the phone asks for no key, answers an offering challenge as 1.5.5, and reads no close as a key refusal', async () => {
  const ws = new RelayHoldingSocket();
  const closed: Array<{ code: number; reason: string }> = [];
  const made = await makeDeps(ws, () => 1_000, closed);
  const outcome = sessionOutcome(ws, made.deps, made.pairing);
  ws.onopen?.();
  const challenge = { ...createRelayE2EEChallenge(), deviceKey: 1 as const };
  const helloSent = ws.waitForSend((frame) => typeof frame === 'string' && frame.includes('e2ee-hello'));
  ws.onmessage?.({ data: JSON.stringify(challenge) });
  const hello = JSON.parse((await helloSent) as string);
  assert.deepEqual(
    [hello.devicePublicKey, hello.deviceSignature, hello.deviceApproval],
    [undefined, undefined, undefined]
  );
  assert.equal(
    (await acceptRelayE2EEClientHello(made.identity, challenge, hello)).devicePublicKey,
    null,
    'the PC reads no key'
  );
  ws.onclose?.({ code: 4004, reason: 'this device answers with its device key' });
  assert.notEqual(await outcome, 'opened');
  assert.deepEqual(
    closed.map((close) => close.reason),
    ['this device answers with its device key'],
    'the close as the PC gave it, not a withheld or unavailable key'
  );
});

test('a device key the page cannot have ends the attempt instead of answering without it', async () => {
  const ws = new RelayHoldingSocket();
  const made = await makeDeps(ws, () => 1_000, []);
  const deps: RelayConnectorDeps = {
    ...made.deps,
    deviceKey: () => Promise.reject(new Error('IndexedDB is unavailable')),
  };
  const state: ConnectorState = { active: null, current: null, parked: null };
  const outcome = new Promise<'opened' | Error>((resolve) => {
    new RelaySession({
      state,
      deps,
      ws,
      url: 'wss://relay.test/ws',
      pairing: made.pairing,
      reuse: null,
      sink: { frame: () => {}, closed: () => {} },
      resolve: () => resolve('opened'),
      reject: resolve,
    });
  });
  ws.onopen?.();
  ws.onmessage?.({ data: JSON.stringify({ ...createRelayE2EEChallenge(), deviceKey: 1 }) });
  const error = await outcome;
  assert.notEqual(error, 'opened');
  assert.equal(
    ws.sent.some((frame) => typeof frame === 'string' && frame.includes('e2ee-hello')),
    false,
    'no hello without the key'
  );
  assert.equal(ws.closes.length, 1, 'the socket is closed; the next attempt tries again');
});
