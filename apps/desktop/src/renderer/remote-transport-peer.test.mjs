import assert from 'node:assert/strict';
import test from 'node:test';

import {
  acceptRelayE2EEClientHello,
  createRelayE2EEChallenge,
  createRelayE2EEClientHandshake,
  generateRelayE2EEServerIdentity,
  relayE2EEPairingMaterial,
  RELAY_E2EE_RELAY_LANE,
} from '../shared/remote-e2ee.ts';
import {
  REMOTE_TRANSPORT_BUFFER_HIGH_BYTES,
  REMOTE_TRANSPORT_BUFFER_LOW_BYTES,
  REMOTE_TRANSPORT_CONTROL_RESERVE_BYTES,
  REMOTE_TRANSPORT_ASSEMBLY_IDLE_MS,
  REMOTE_TRANSPORT_MAX_CONTROL_BOX_BYTES,
  REMOTE_TRANSPORT_MAX_CONTROL_PLAINTEXT_BYTES,
  REMOTE_TRANSPORT_PREFIX_BYTES,
  remoteTransportControlBytes,
  RemoteTransportAssemblyPool,
  RemoteTransportMessageAssembler,
  RemoteTransportReceiver,
  RemoteTransportSender,
  decodeRemoteTransportMessage,
  encodeRemoteTransportControl,
  encodeRemoteTransportRecord,
  readRemoteTransportControl,
  remoteTransportAck,
  remoteTransportAssemblyPool,
  remoteTransportPing,
  remoteTransportRepair,
  splitRemoteTransportPayload,
} from '../shared/remote-transport.ts';
import { createRemoteTransportPeer, remoteTransportOptIn } from './remote-transport-peer.ts';

const until = async (condition, what = 'condition') => {
  const deadline = Date.now() + 20_000;
  while (!(await condition())) {
    if (Date.now() >= deadline) throw new Error(`${what} did not settle`);
    await new Promise((resolve) => setImmediate(resolve));
  }
};
/** Reads `wire` as the PC until `predicate(desk)` holds: the awaited event is a
 *  specific message the phone must send, not a fixed delay. */
const expectOn = (s, wire, lane, predicate, what) =>
  until(async () => {
    await s.desk.drain(wire, lane);
    return predicate(s.desk);
  }, what);
const relayLane = RELAY_E2EE_RELAY_LANE;

const FP = Array.from({ length: 32 }, (_, i) => (i + 16).toString(16).toUpperCase()).join(':');
const FP2 = FP.replace(/^10/u, '11');
const sdpWith = (fp) => `v=0\r\no=- 1 2 IN IP4 127.0.0.1\r\ns=-\r\na=fingerprint:sha-256 ${fp}\r\n`;
const CONN = 'conn-0001';
const LANE = { kind: 'direct', epoch: 1, connectionId: CONN };

class FakeChannel {
  constructor(label, ordered = true) {
    this.label = label;
    this.ordered = ordered;
    this.readyState = 'connecting';
    this.bufferedAmount = 0;
    this.bufferedAmountLowThreshold = 0;
    this.thresholdAtFirstSend = null;
    this.sent = [];
  }
  send(data) {
    if (this.readyState !== 'open') throw new Error('not open');
    this.thresholdAtFirstSend ??= this.bufferedAmountLowThreshold;
    this.sent.push(data);
    // As a browser does: queued until the stack takes it.
    this.bufferedAmount += data.byteLength;
  }
  open() {
    this.readyState = 'open';
    this.onopen?.();
  }
  close() {
    this.readyState = 'closed';
  }
  /** The far end closed the connection. */
  remoteClose() {
    this.readyState = 'closed';
    this.onclose?.();
  }
}

class FakePeer {
  constructor(config) {
    this.config = config;
    this.sctp = { maxMessageSize: 65_536 };
    this.connectionState = 'new';
    this.iceConnectionState = 'new';
    this.closed = false;
    this.added = [];
    this.certificate = FP;
    FakePeer.last = this;
  }
  async setRemoteDescription(description) {
    this.remote = description;
  }
  async createAnswer() {
    return { type: 'answer', sdp: sdpWith(FP) };
  }
  async setLocalDescription(description) {
    this.localDescription = description;
  }
  async addIceCandidate(candidate) {
    this.added.push(candidate);
  }
  async getStats() {
    const report = new Map([
      ['t', { id: 't', type: 'transport', dtlsState: 'connected', remoteCertificateId: 'c' }],
      ['c', { id: 'c', type: 'certificate', fingerprint: this.certificate, fingerprintAlgorithm: 'sha-256' }],
    ]);
    // A selected pair is reported only when the test names the local candidate's type.
    if (this.localType) {
      report.get('t').selectedCandidatePairId = 'p';
      report.set('p', { id: 'p', type: 'candidate-pair', localCandidateId: 'l', remoteCandidateId: 'r' });
      report.set('l', { id: 'l', type: 'local-candidate', candidateType: this.localType, protocol: 'udp' });
      report.set('r', { id: 'r', type: 'remote-candidate', candidateType: 'host', protocol: 'udp' });
    }
    return report;
  }
  close() {
    this.closed = true;
  }
  connect() {
    this.connectionState = 'connected';
    this.onconnectionstatechange?.();
  }
  channel(label, ordered = true) {
    const channel = new FakeChannel(label, ordered);
    this.ondatachannel({ channel });
    return channel;
  }
}

/** The PC side: a real server channel and the shared stream core. */
class Desk {
  constructor(server, sessionId) {
    this.server = server;
    this.sessionId = sessionId;
    this.sender = new RemoteTransportSender();
    this.receiver = new RemoteTransportReceiver();
    this.assembler = new RemoteTransportMessageAssembler(new RemoteTransportAssemblyPool());
    this.cursors = new Map();
    this.controls = [];
    this.apps = [];
    this.fragment = 0;
  }
  async records(payload) {
    const out = [];
    for (const part of splitRemoteTransportPayload(payload, ++this.fragment)) {
      const box = await this.server.encryptBinary(part);
      this.sender.push(box);
      out.push(encodeRemoteTransportRecord(box));
    }
    return out;
  }
  async control(message, lane = RELAY_E2EE_RELAY_LANE) {
    return encodeRemoteTransportControl(await this.server.sealControl(message, lane));
  }
  /** Reads what the phone put on `wire` (one lane) since the last read. */
  async drain(wire, lane) {
    const from = this.cursors.get(wire) ?? 0;
    this.cursors.set(wire, wire.length);
    for (const raw of wire.slice(from)) {
      const message = decodeRemoteTransportMessage(raw);
      if (message.kind === 'control') {
        const control = readRemoteTransportControl(await this.server.openControl(message.box, lane), 'client');
        if (control) this.controls.push({ ...control, lane });
        continue;
      }
      this.receiver.accept(message, 0);
      for (let next = this.receiver.next(); next; next = this.receiver.next()) {
        const value = await this.server.decryptJson(next.box);
        this.receiver.commit(next.sequence, 0);
        const result = this.assembler.accept(value, 0);
        if (result.state === 'complete') this.apps.push(result.payload);
      }
    }
  }
  ref(generation = 1) {
    return { v: 1, sessionId: this.sessionId, connectionId: CONN, generation };
  }
}

function fakeTimers() {
  const live = new Map();
  let next = 1;
  return {
    live,
    setTimeout(fn, ms) {
      live.set(next, { fn, ms });
      return next++;
    },
    clearTimeout(id) {
      live.delete(id);
    },
    run() {
      const due = [...live.values()];
      live.clear();
      for (const timer of due) timer.fn();
    },
  };
}

/** A confirmed transport session: the phone peer over a fake relay, the desk
 *  beside it, `e2ee-ready` already delivered as record 1. */
async function session({ confirm = true, holdSignals, createPeer } = {}) {
  const identity = await generateRelayE2EEServerIdentity();
  const challenge = { ...createRelayE2EEChallenge(), binaryFrames: 1, transportWebrtc: 1 };
  const client = await createRelayE2EEClientHandshake(relayE2EEPairingMaterial(identity), challenge, {
    transportWebrtc: true,
    helloFields: { viewSync: 1 },
  });
  const server = await acceptRelayE2EEClientHello(identity, challenge, client.hello);
  const clock = { now: 1_000 };
  const timers = fakeTimers();
  const relay = { sent: [], bufferedAmount: 0 };
  const view = { visible: true };
  const delivered = [];
  const fatal = [];
  const progress = [];
  const peer = createRemoteTransportPeer({
    channel: client.channel,
    sessionId: challenge.challenge,
    relay: { send: (data) => relay.sent.push(data), bufferedAmount: () => relay.bufferedAmount },
    deliver: (payload) => {
      if (payload?.type === 'e2ee-ready') {
        client.channel.confirmHandshake(payload);
        peer.confirm();
      }
      delivered.push(payload);
    },
    progress: () => progress.push(delivered.length),
    fatal: (error) => fatal.push(error),
    createPeer: createPeer ?? ((config) => new FakePeer(config)),
    ...(holdSignals ? { holdSignals } : {}),
    visible: () => view.visible,
    now: () => clock.now,
    timers,
    log() {},
  });
  const desk = new Desk(server, challenge.challenge);
  /** Hands frames to the phone; `ready` is the observable milestone that shows
   *  they took effect (bounded by `until`), when they have one. */
  const feed = async (messages, into = (raw) => peer.receiveRelay(raw), ready = null) => {
    for (const raw of messages.flat(Infinity)) into(raw);
    if (ready) await until(ready, 'the fed frames to take effect');
  };
  let barrierId = 1_000;
  /** Everything fed so far (on any carrier) has been processed: control boxes are opened in arrival order, so the answer to a
   *  later relay ping proves them, and the records are done once the peer has settled. */
  const barrier = async () => {
    barrierId += 1;
    const id = barrierId;
    peer.receiveRelay(await desk.control(remoteTransportPing(id)));
    await expectOn(
      { desk },
      relay.sent,
      relayLane,
      (d) => d.controls.some((c) => c.t === 'pong' && c.id === id),
      'barrier'
    );
    await peer.settled();
  };
  const s = { peer, desk, relay, clock, timers, view, delivered, fatal, progress, feed, barrier, server, client };
  if (confirm) {
    await feed(
      await desk.records({ type: 'e2ee-ready', version: 1, ...server.handshakeConfirmation() }),
      undefined,
      () => delivered.length === 1
    );
  }
  return s;
}

/** Offers a direct carrier, connects it and opens both channels. */
async function connectDirect(s, { maxMessageSize = 65_536, certificate = FP, localType } = {}) {
  const { desk, feed } = s;
  desk.server.registerControlLane(LANE);
  const previous = FakePeer.last;
  await feed(
    [
      await desk.control({
        ...desk.ref(),
        t: 'offer',
        sdp: sdpWith(FP),
        fingerprints: [{ algorithm: 'sha-256', value: FP }],
        iceServers: [{ urls: ['turn:turn.example:3478'], username: 'u', credential: 'secret' }],
      }),
    ],
    undefined,
    () => FakePeer.last !== previous
  );
  const pc = FakePeer.last;
  pc.sctp.maxMessageSize = maxMessageSize;
  pc.certificate = certificate;
  pc.localType = localType;
  const app = pc.channel('mixdog-transport');
  const control = pc.channel('mixdog-transport-control');
  app.open();
  control.open();
  pc.connect();
  // The phone answered the offer, or (a gate refusing the carrier) closed it, on the relay.
  const gated = maxMessageSize !== 65_536 || certificate !== FP;
  await expectOn(
    s,
    s.relay.sent,
    relayLane,
    (d) => d.controls.some((c) => c.t === (gated ? 'close' : 'answer')),
    gated ? 'the refusal' : 'the answer'
  );
  return { pc, app, control };
}

const directPings = (s) => s.desk.controls.filter((c) => c.t === 'ping' && c.lane?.kind === 'direct');

/** Answers the phone's next (not yet answered) ping on the direct control channel. */
async function pongDirect(s, link) {
  const known = directPings(s).length;
  await expectOn(
    s,
    link.control.sent,
    LANE,
    () => directPings(s).length > known,
    'a ping on the direct control channel'
  );
  const ping = directPings(s).at(-1);
  const firstPromotion = !s.desk.controls.some((c) => c.t === 'ack' && c.lane?.kind === 'direct');
  await s.feed(
    [await s.desk.control({ v: 1, t: 'pong', id: ping.id }, LANE)],
    (raw) => link.control.onmessage({ data: raw }),
    () => s.peer.diagnostics().path !== 'relay'
  );
  // The first promotion acks on the new carrier: that reply is the event that
  // ends the handshake's traffic, so later byte counts start from a quiet link.
  if (firstPromotion) {
    await expectOn(
      s,
      link.control.sent,
      LANE,
      (d) => d.controls.some((c) => c.t === 'ack' && c.lane?.kind === 'direct'),
      'the ack of the promotion'
    );
  }
}

test('the phone opts in only when the PC offered the transport (with binary frames) and WebRTC exists', () => {
  assert.equal(remoteTransportOptIn({ transportWebrtc: 1, binaryFrames: 1 }, true), true);
  // A PC without the capability (an older one): never.
  assert.equal(remoteTransportOptIn({ binaryFrames: 1 }, true), false);
  assert.equal(remoteTransportOptIn({}, true), false);
  assert.equal(remoteTransportOptIn({ transportWebrtc: 0, binaryFrames: 1 }, true), false);
  assert.equal(remoteTransportOptIn({ transportWebrtc: true, binaryFrames: 1 }, true), false, 'exactly 1');
  assert.equal(remoteTransportOptIn({ transportWebrtc: 1 }, true), false, 'needs binary frames');
  // A page that cannot run WebRTC stays on the legacy path.
  assert.equal(remoteTransportOptIn({ transportWebrtc: 1, binaryFrames: 1 }, false), false);
});

test('nothing is sent before the confirmation; acks start after it', async () => {
  const s = await session({ confirm: false });
  await s.feed(
    await s.desk.records({ type: 'e2ee-ready', version: 1, transcript: 'A'.repeat(43) }),
    undefined,
    () => s.fatal.length === 1
  );
  // The caller refused the altered transcript (confirmHandshake threw): fatal, silent.
  assert.equal(s.fatal.length, 1);
  assert.deepEqual(s.relay.sent, []);

  const ok = await session();
  ok.clock.now += 25;
  ok.timers.run();
  await until(() => ok.relay.sent.length > 0, 'an ack after confirmation');
  await ok.desk.drain(ok.relay.sent, RELAY_E2EE_RELAY_LANE);
  assert.equal(ok.desk.controls[0].t, 'ack');
  assert.equal(ok.desk.controls[0].through, 1);
});

test('sending: split, seal, sender; large messages fragment and reassemble', async () => {
  const s = await session();
  const big = { method: 'upload', data: 'x'.repeat(1_500_000) };
  assert.equal(await s.peer.send(big), true);
  await s.desk.drain(s.relay.sent, RELAY_E2EE_RELAY_LANE);
  assert.deepEqual(s.desk.apps, [big]);
  assert.equal(s.peer.diagnostics().sender.nextSequence, 3, 'two fragments, two records');
});

test('a pre-seal refusal leaves the next sequence unchanged', async () => {
  const s = await session();
  for (let index = 0; index < 9; index += 1) await s.peer.send({ fill: 'y'.repeat(900_000) });
  const before = s.peer.diagnostics().sender.nextSequence;
  assert.equal(await s.peer.send({ method: 'motion' }, { droppable: true }), false, 'dropped before sealing');
  assert.equal(s.peer.diagnostics().sender.nextSequence, before);
  await assert.rejects(s.peer.send({ huge: 'z'.repeat(64 * 1024 * 1024) }), /message size/);
  assert.equal(s.peer.diagnostics().sender.nextSequence, before);
});

test('every sealed message reaches the relay: a full relay queue delays, never drops', async () => {
  const s = await session();
  const baseline = s.relay.sent.length;
  s.relay.bufferedAmount = REMOTE_TRANSPORT_BUFFER_HIGH_BYTES;
  await s.peer.send({ id: 1, method: 'a' });
  await s.peer.send({ id: 2, method: 'b' });
  assert.equal(s.relay.sent.length, baseline, 'held while the relay queue is full');
  s.relay.bufferedAmount = 0;
  s.timers.run();
  await s.desk.drain(s.relay.sent, RELAY_E2EE_RELAY_LANE);
  assert.deepEqual(
    s.desk.apps.map((app) => app.id),
    [1, 2]
  );
});

test('loss recovery: a dropped middle record and a dropped final record are both repaired', async () => {
  const s = await session();
  const r = [];
  for (let id = 2; id <= 5; id += 1) r.push(await s.desk.records({ id }));
  await s.feed([r[1], r[2], r[3]], undefined, () => s.peer.diagnostics().receiver.bufferedRecords === 3);
  s.timers.run();
  await expectOn(s, s.relay.sent, relayLane, (d) => d.controls.some((c) => c.t === 'repair'), 'the repair request');
  const repair = s.desk.controls.find((c) => c.t === 'repair');
  assert.ok(
    repair,
    JSON.stringify([s.desk.controls, s.timers.live.size, String(s.fatal), s.peer.diagnostics().receiver])
  );
  assert.deepEqual(repair.sequences, [2], 'one box names the round');
  await s.feed([r[0]], undefined, () => s.delivered.length === 5);
  assert.deepEqual(
    s.delivered.slice(1).map((p) => p.id),
    [2, 3, 4, 5]
  );

  const last = await s.desk.records({ id: 6 });
  // Never arrives; the PC's probe says it was sent. Its pong shows it was taken.
  await s.feed([await s.desk.control(remoteTransportPing(41, 6))]);
  await expectOn(s, s.relay.sent, relayLane, (d) => d.controls.some((c) => c.t === 'pong' && c.id === 41), 'the pong');
  s.clock.now += 1_000;
  s.timers.run();
  await expectOn(
    s,
    s.relay.sent,
    relayLane,
    (d) =>
      d.controls.some((c) => c.t === 'pong' && c.id === 41) &&
      d.controls.filter((c) => c.t === 'repair').at(-1)?.sequences?.[0] === 6,
    'the pong and the repair of the final record'
  );
  assert.deepEqual(s.desk.controls.filter((c) => c.t === 'repair').at(-1).sequences, [6]);
  assert.ok(s.desk.controls.some((c) => c.t === 'pong' && c.id === 41));
  await s.feed([last], undefined, () => s.delivered.at(-1)?.id === 6);
  assert.equal(s.delivered.at(-1).id, 6);
});

test('the phone probes with ping.sent and re-sends what the PC repairs', async () => {
  const s = await session();
  await s.peer.send({ id: 7 });
  await s.desk.drain(s.relay.sent, RELAY_E2EE_RELAY_LANE);
  s.clock.now += 2_000;
  s.timers.run();
  await expectOn(s, s.relay.sent, relayLane, (d) => d.controls.some((c) => c.t === 'ping'), 'the probe');
  const probe = s.desk.controls.filter((c) => c.t === 'ping').at(-1);
  assert.equal(probe.sent, 1);
  const count = s.relay.sent.length;
  await s.feed([await s.desk.control(remoteTransportRepair([1]))], undefined, () => s.relay.sent.length >= count + 1);
  assert.equal(s.relay.sent.length, count + 1, 'the repaired record went again');
});

test('only a matched pong on its own carrier feeds the RTT, once', async () => {
  const s = await session();
  s.peer.wake();
  await expectOn(s, s.relay.sent, relayLane, (d) => d.controls.some((c) => c.t === 'ping'), 'the wake ping');
  const ping = s.desk.controls.filter((c) => c.t === 'ping').at(-1);
  await s.feed([await s.desk.control({ v: 1, t: 'pong', id: 999 })]);
  await s.barrier();
  assert.equal(s.peer.diagnostics().relayRttMs, 333, 'unknown id: no sample');
  s.clock.now += 100;
  await s.feed(
    [await s.desk.control({ v: 1, t: 'pong', id: ping.id })],
    undefined,
    () => s.peer.diagnostics().relayRttMs === 100
  );
  assert.equal(s.peer.diagnostics().relayRttMs, 100);
  s.clock.now += 400;
  await s.feed([await s.desk.control({ v: 1, t: 'pong', id: ping.id })]);
  await s.barrier();
  assert.equal(s.peer.diagnostics().relayRttMs, 100, 'consumed once');
});

test('answering: ICE from the offer, both ordered channels, threshold first, path validation, then promotion', async () => {
  const s = await session();
  const link = await connectDirect(s);
  assert.deepEqual(link.pc.config.iceServers, [
    { urls: ['turn:turn.example:3478'], username: 'u', credential: 'secret' },
  ]);
  await s.desk.drain(s.relay.sent, RELAY_E2EE_RELAY_LANE);
  const answer = s.desk.controls.find((c) => c.t === 'answer');
  assert.deepEqual(answer.fingerprints, [{ algorithm: 'sha-256', value: FP }]);
  await until(() => link.control.sent.length > 0, 'the first path-validation ping');
  assert.equal(link.control.thresholdAtFirstSend, REMOTE_TRANSPORT_BUFFER_LOW_BYTES);
  assert.equal(s.peer.diagnostics().path, 'relay', 'not before a round trip');
  await pongDirect(s, link);
  assert.equal(s.peer.diagnostics().path, 'direct');
  await s.peer.send({ id: 9 });
  await s.desk.drain(link.app.sent, LANE);
  assert.equal(s.desk.apps.at(-1).id, 9);
  assert.equal(link.app.thresholdAtFirstSend, REMOTE_TRANSPORT_BUFFER_LOW_BYTES);
});

/** The record sequences on `wire`, in order. */
const recordSequences = (wire) =>
  wire
    .map((raw) => decodeRemoteTransportMessage(raw))
    .filter((message) => message.kind !== 'control')
    .map((message) => message.sequence);

test('promotion: a record the relay still holds goes again on the direct path, and the PC delivers it once', async () => {
  const s = await session();
  const link = await connectDirect(s);
  const relayBefore = s.relay.sent.length;
  await s.peer.send({ id: 70 });
  await until(() => recordSequences(s.relay.sent.slice(relayBefore)).length > 0, 'the record on the relay');
  const [sequence] = recordSequences(s.relay.sent.slice(relayBefore));
  await pongDirect(s, link);
  // The relay is the slower path: the PC reads the direct one first.
  await expectOn(s, link.app.sent, LANE, (d) => d.apps.some((app) => app.id === 70), 'the record on the direct path');
  assert.ok(recordSequences(link.app.sent).includes(sequence));
  await s.desk.drain(s.relay.sent, relayLane);
  assert.equal(s.desk.apps.filter((app) => app.id === 70).length, 1, 'the relay copy is dropped');
});

test('promotion to a TURN path sends nothing again: that path runs through the same host as the relay', async () => {
  const s = await session();
  const link = await connectDirect(s, { localType: 'relay' });
  const relayBefore = s.relay.sent.length;
  await s.peer.send({ id: 71 });
  await expectOn(s, s.relay.sent, relayLane, (d) => d.apps.some((app) => app.id === 71), 'the record on the relay');
  const [sequence] = recordSequences(s.relay.sent.slice(relayBefore));
  await pongDirect(s, link);
  assert.equal(s.peer.diagnostics().path, 'turn');
  await s.peer.send({ id: 72 });
  await expectOn(s, link.app.sent, LANE, (d) => d.apps.some((app) => app.id === 72), 'a later record on the TURN path');
  assert.ok(!recordSequences(link.app.sent).includes(sequence), 'the record the relay carried is not sent again');
});

test('the message-size gate and the fingerprint keep a carrier off', async () => {
  for (const options of [{ maxMessageSize: 16_384 }, { certificate: FP2 }]) {
    const s = await session();
    const link = await connectDirect(s, options);
    await s.desk.drain(s.relay.sent, RELAY_E2EE_RELAY_LANE);
    assert.ok(s.desk.controls.some((c) => c.t === 'close'));
    assert.equal(link.pc.closed, true);
    assert.equal(s.peer.diagnostics().path, 'relay');
  }
});

test('an unordered channel is refused', async () => {
  const s = await session();
  const previous = FakePeer.last;
  await s.feed(
    [
      await s.desk.control({
        ...s.desk.ref(),
        t: 'offer',
        sdp: sdpWith(FP),
        fingerprints: [{ algorithm: 'sha-256', value: FP }],
        iceServers: [],
      }),
    ],
    undefined,
    () => FakePeer.last !== previous
  );
  FakePeer.last.channel('mixdog-transport-control', false);
  assert.equal(FakePeer.last.closed, true);
});

test('backpressure: a drain between the high mark and the listener is not missed', async () => {
  const s = await session();
  const link = await connectDirect(s);
  await pongDirect(s, link);
  link.app.bufferedAmount = REMOTE_TRANSPORT_BUFFER_HIGH_BYTES;
  let handler = null;
  Object.defineProperty(link.app, 'onbufferedamountlow', {
    get: () => handler,
    set(value) {
      handler = value;
      // It drained before anyone listened.
      link.app.bufferedAmount = 0;
    },
  });
  const count = link.app.sent.length;
  await s.peer.send({ id: 10 });
  await until(() => link.app.sent.length >= count + 1, 'the record on the carrier');
  assert.equal(link.app.sent.length, count + 1);
});

test('a bare e2ee-ready on a transport session ends it, unopened and unanswered', async () => {
  const s = await session({ confirm: false });
  const bare = await s.server.encryptBinary({ type: 'e2ee-ready', version: 1, ...s.server.handshakeConfirmation() });
  s.peer.receiveRelay(bare.buffer);
  await until(() => s.fatal.length === 1, 'the session ends');
  assert.match(String(s.fatal[0]), /bare box/);
  assert.deepEqual(s.delivered, []);
  assert.deepEqual(s.relay.sent, []);
});

test('control stays responsive while bulk saturates the direct carrier; the queue bound holds', async () => {
  const s = await session();
  const link = await connectDirect(s);
  await pongDirect(s, link);
  // Bulk filled its share of the aggregate bound; more keeps arriving.
  link.app.bufferedAmount = REMOTE_TRANSPORT_BUFFER_HIGH_BYTES - REMOTE_TRANSPORT_CONTROL_RESERVE_BYTES;
  const appBefore = link.app.sent.length;
  for (let id = 20; id < 24; id += 1) await s.peer.send({ id, data: 'b'.repeat(200_000) });
  assert.equal(link.app.sent.length, appBefore, 'nothing written past the aggregate bound');
  // The PC probes on the control channel and sends records: both get answers at once.
  const controlBefore = link.control.sent.length;
  const directAcks = () => s.desk.controls.filter((c) => c.t === 'ack' && c.lane?.kind === 'direct').length;
  const acksBefore = directAcks();
  await s.feed(
    [
      await s.desk.control(remoteTransportPing(77), LANE),
      ...(await s.desk.records({ id: 'x' })),
      ...(await s.desk.records({ id: 'y' })),
    ],
    (raw) => (decodeRemoteTransportMessage(raw).kind === 'control' ? link.control : link.app).onmessage({ data: raw })
  );
  await expectOn(
    s,
    link.control.sent,
    LANE,
    (d) => d.controls.some((c) => c.t === 'pong' && c.id === 77) && directAcks() > acksBefore,
    'the pong and the ack'
  );
  const fresh = s.desk.controls
    .slice(-2)
    .map((c) => c.t)
    .sort();
  assert.ok(link.control.sent.length >= controlBefore + 2);
  assert.deepEqual(fresh, ['ack', 'pong']);
  assert.ok(s.desk.controls.some((c) => c.t === 'pong' && c.id === 77));
  // Drained: the held bulk goes out, in order.
  link.app.bufferedAmount = 0;
  link.app.onbufferedamountlow();
  await s.desk.drain(link.app.sent, LANE);
  assert.deepEqual(
    s.desk.apps.slice(-4).map((app) => app.id),
    [20, 21, 22, 23]
  );
});

/** Carrier bytes of one sealed control message (JSON, box header and tag, prefix). */
const controlWire = (message) =>
  remoteTransportControlBytes(message) +
  REMOTE_TRANSPORT_MAX_CONTROL_BOX_BYTES -
  REMOTE_TRANSPORT_MAX_CONTROL_PLAINTEXT_BYTES +
  REMOTE_TRANSPORT_PREFIX_BYTES;
const combined = (link) => link.app.bufferedAmount + link.control.bufferedAmount;

test('aggregate bound: a nearly full control channel stops bulk, control never passes 8 MiB, the latest pong is kept', async () => {
  const s = await session();
  const link = await connectDirect(s);
  await pongDirect(s, link);
  // Room for exactly three pongs left in the whole bound.
  const pong = controlWire({ v: 1, t: 'pong', id: 31 });
  link.app.bufferedAmount = 0;
  link.control.bufferedAmount = REMOTE_TRANSPORT_BUFFER_HIGH_BYTES - 3 * pong;
  const appBefore = link.app.sent.length;
  const controlBefore = link.control.sent.length;
  await s.peer.send({ id: 30 });
  assert.equal(link.app.sent.length, appBefore, 'no bulk past the aggregate bound');
  for (let id = 31; id <= 40; id += 1) {
    await s.feed([await s.desk.control(remoteTransportPing(id), LANE)], (raw) => link.control.onmessage({ data: raw }));
  }
  // The relay barrier is answered only after all ten pings were handled.
  await s.barrier();
  assert.ok(combined(link) <= REMOTE_TRANSPORT_BUFFER_HIGH_BYTES, 'channels within the bound');
  assert.ok(s.peer.diagnostics().queueDepth <= REMOTE_TRANSPORT_BUFFER_HIGH_BYTES, 'aggregate within the bound');
  await until(() => link.control.sent.length >= controlBefore + 3, 'the pongs that fit');
  assert.equal(link.control.sent.length, controlBefore + 3, 'what fits went; nothing more was sealed');
  // Either channel's low event resumes: here the control channel's.
  link.control.bufferedAmount = 0;
  link.control.onbufferedamountlow();
  await expectOn(
    s,
    link.control.sent,
    LANE,
    (d) => d.controls.some((c) => c.t === 'pong' && c.id === 40),
    'the coalesced pong after the low event'
  );
  const pongs = s.desk.controls
    .filter((c) => c.t === 'pong' && c.id > 30 && c.lane?.kind === 'direct')
    .map((c) => c.id);
  assert.deepEqual(
    pongs,
    [31, 32, 33, 40],
    'in lane order, the coalesced one last (a reordered box would read as stale)'
  );
  await expectOn(s, link.app.sent, LANE, (d) => d.apps.at(-1)?.id === 30, 'bulk once there is room');
  assert.equal(s.desk.apps.at(-1).id, 30, 'bulk follows once there is room');
});

test('ping flood with both channels saturated: nothing grows past the bound, one pong answers it', async () => {
  const s = await session();
  const link = await connectDirect(s);
  await pongDirect(s, link);
  link.app.bufferedAmount = REMOTE_TRANSPORT_BUFFER_HIGH_BYTES / 2;
  link.control.bufferedAmount = REMOTE_TRANSPORT_BUFFER_HIGH_BYTES / 2;
  const controlBefore = link.control.sent.length;
  const pings = [];
  for (let id = 101; id <= 300; id += 1) pings.push(await s.desk.control(remoteTransportPing(id), LANE));
  for (const raw of pings) link.control.onmessage({ data: raw });
  // The relay barrier is answered only after all 200 pings were handled.
  await s.barrier();
  assert.equal(link.control.sent.length, controlBefore);
  assert.ok(s.peer.diagnostics().queueDepth <= REMOTE_TRANSPORT_BUFFER_HIGH_BYTES);
  assert.equal(s.peer.diagnostics().path, 'direct', 'regenerable control never fails the carrier');
  assert.deepEqual(s.fatal, []);
  link.app.bufferedAmount = 0;
  link.app.onbufferedamountlow();
  await expectOn(
    s,
    link.control.sent,
    LANE,
    (d) => d.controls.some((c) => c.t === 'pong' && c.id === 300),
    'the one pong that answers the flood'
  );
  assert.deepEqual(
    s.desk.controls.filter((c) => c.t === 'pong' && c.id > 100 && c.lane?.kind === 'direct').map((c) => c.id),
    [300]
  );
});

test('a repair that finds no room fails the direct carrier and goes on the relay lane', async () => {
  const s = await session();
  const link = await connectDirect(s);
  await pongDirect(s, link);
  const records = [];
  for (let id = 2; id <= 5; id += 1) records.push(await s.desk.records({ id }));
  link.control.bufferedAmount = REMOTE_TRANSPORT_BUFFER_HIGH_BYTES;
  // Record 2 never arrives; 3..5 show it lost.
  await s.feed(
    [records[1], records[2], records[3]],
    (raw) => link.app.onmessage({ data: raw }),
    () => s.peer.diagnostics().receiver.bufferedRecords === 3
  );
  s.timers.run();
  await until(() => link.pc.closed, 'the direct carrier failing');
  assert.equal(s.peer.diagnostics().path, 'relay');
  await expectOn(
    s,
    s.relay.sent,
    relayLane,
    (d) =>
      d.controls.some((c) => c.t === 'close' && c.detail === 'control-backlog') &&
      d.controls.some((c) => c.t === 'repair' && c.lane.kind === 'relay'),
    'the close and the repair on the relay'
  );
  assert.ok(s.desk.controls.some((c) => c.t === 'close' && c.reason === 'stall' && c.detail === 'control-backlog'));
  assert.deepEqual(s.desk.controls.find((c) => c.t === 'repair' && c.lane.kind === 'relay')?.sequences, [2]);
});

test('sendPromptly: true once handed to a carrier; false at once when it cannot be, and it still goes', async () => {
  const s = await session();
  const before = s.relay.sent.length;
  assert.equal(await s.peer.sendPromptly({ method: 'setForeground', params: [false, 'b'] }), true);
  assert.ok(s.relay.sent.length > before, 'on the carrier before it resolved');

  // A fragmented upload ahead of it: no waiting.
  const upload = s.peer.send({ method: 'upload', data: 'u'.repeat(3_000_000) });
  assert.equal(await s.peer.sendPromptly({ method: 'setForeground', params: [false, 'c'] }), false);
  await upload;
  // A full window: no waiting either; it goes once acks make room.
  const blocked = await session();
  for (let index = 0; index < 9; index += 1) await blocked.peer.send({ fill: 'y'.repeat(900_000) });
  assert.equal(await blocked.peer.sendPromptly({ method: 'setForeground', params: [false, 'd'] }), false);
  await blocked.desk.drain(blocked.relay.sent, RELAY_E2EE_RELAY_LANE);
  await blocked.feed([await blocked.desk.control(remoteTransportAck(9))]);
  await until(async () => {
    await blocked.desk.drain(blocked.relay.sent, RELAY_E2EE_RELAY_LANE);
    return blocked.desk.apps.some((app) => app.params?.[1] === 'd');
  }, 'the report after room');
});

test('suspension sends close{suspended} for the last offered connection even after it closed', async () => {
  const s = await session();
  const link = await connectDirect(s);
  await s.feed(
    [await s.desk.control({ ...s.desk.ref(), t: 'close', reason: 'stall' })],
    undefined,
    () => link.pc.closed
  );
  assert.equal(link.pc.closed, true);
  await s.peer.suspend();
  await s.desk.drain(s.relay.sent, RELAY_E2EE_RELAY_LANE);
  const close = s.desk.controls.at(-1);
  assert.equal(close.t, 'close');
  assert.equal(close.reason, 'suspended');
  assert.equal(close.connectionId, CONN);
});

test('wake: ping at once on both carriers; an open channel is unproven until answered', async () => {
  const s = await session();
  const link = await connectDirect(s);
  await pongDirect(s, link);
  s.peer.hidden();
  assert.equal(s.timers.live.size, 0, 'no timer while hidden');
  const relayBefore = s.relay.sent.length;
  const controlBefore = link.control.sent.length;
  s.peer.wake();
  await until(
    () => s.relay.sent.length > relayBefore && link.control.sent.length > controlBefore,
    'a ping on both carriers'
  );
  assert.ok(s.relay.sent.length > relayBefore && link.control.sent.length > controlBefore);
  assert.equal(s.peer.diagnostics().path, 'relay');
  await pongDirect(s, link);
  assert.equal(s.peer.diagnostics().path, 'direct');
});

test('suspension tells the PC, and the connected peer closes only once the PC closes it', async () => {
  const s = await session();
  const link = await connectDirect(s);
  await pongDirect(s, link);
  await s.peer.suspend();
  await s.desk.drain(s.relay.sent, RELAY_E2EE_RELAY_LANE);
  const close = s.desk.controls.at(-1);
  assert.equal(close.t, 'close');
  assert.equal(close.reason, 'suspended');
  assert.equal(close.connectionId, CONN);
  // Nothing of the direct connection closes here first: its teardown would reach the PC before the
  // relay's close{suspended}, and the PC would record the drop as a channel failure.
  assert.equal(link.pc.closed, false);
  assert.equal(link.app.readyState, 'open');
  assert.equal(link.control.readyState, 'open');
  const sent = link.app.sent.length + link.control.sent.length;
  link.control.remoteClose();
  assert.equal(link.pc.closed, true, 'the PC closed its side: the connection ends here too');
  assert.equal(link.app.readyState, 'closed');
  assert.equal(link.app.sent.length + link.control.sent.length, sent, 'nothing more went on the direct carrier');
});

test('suspension before the direct connection connected closes it at once', async () => {
  const s = await session();
  s.desk.server.registerControlLane(LANE);
  const previous = FakePeer.last;
  await s.feed(
    [
      await s.desk.control({
        ...s.desk.ref(),
        t: 'offer',
        sdp: sdpWith(FP),
        fingerprints: [{ algorithm: 'sha-256', value: FP }],
        iceServers: [],
      }),
    ],
    undefined,
    () => FakePeer.last !== previous
  );
  const pc = FakePeer.last;
  await s.peer.suspend();
  await s.desk.drain(s.relay.sent, RELAY_E2EE_RELAY_LANE);
  assert.equal(s.desk.controls.at(-1).reason, 'suspended');
  assert.equal(pc.closed, true, 'nothing of it can reach the PC first');
});

test('assembler: wait holds the payload without losing it; a stalled message ends the session', async () => {
  const s = await session();
  const free = remoteTransportAssemblyPool.capacity - remoteTransportAssemblyPool.usedBytes();
  assert.ok(remoteTransportAssemblyPool.tryReserve(free));
  const big = { id: 11, data: 'q'.repeat(1_200_000) };
  const records = await s.desk.records(big);
  await s.feed(records);
  await s.barrier();
  assert.equal(s.delivered.length, 1, 'held while the pool is full');
  remoteTransportAssemblyPool.release(free);
  s.timers.run();
  await until(() => s.delivered.length === 2, 'delivered once room exists');
  assert.equal(s.delivered[1].id, 11);

  const half = await s.desk.records({ id: 12, data: 'r'.repeat(1_200_000) });
  await s.feed([half[0]]);
  await s.barrier();
  s.clock.now += REMOTE_TRANSPORT_ASSEMBLY_IDLE_MS;
  s.timers.run();
  assert.equal(s.fatal.length, 1);
});

test('an authenticated ack releases the window', async () => {
  const s = await session();
  await s.peer.send({ id: 13 });
  await s.feed(
    [await s.desk.control(remoteTransportAck(1))],
    undefined,
    () => s.peer.diagnostics().outstandingBytes === 0
  );
  assert.equal(s.peer.diagnostics().outstandingBytes, 0);
});

test('progress: a record of a message still arriving is reported once authenticated, before the message is whole', async () => {
  const s = await session();
  const base = s.progress.length;
  const wire = (await s.desk.records({ id: 21, data: 'p'.repeat(3_000_000) })).flat();
  assert.ok(wire.length > 4, 'the message spans many relay frames');
  let reportedBeforeWhole = 0;
  for (let i = 0; i < wire.length - 1; i++) {
    s.peer.receiveRelay(wire[i]);
    await s.barrier();
    reportedBeforeWhole = s.progress.length - base;
    assert.equal(s.delivered.length, 1, 'the message is not whole yet');
  }
  assert.ok(reportedBeforeWhole >= 1, 'progress was reported while the message was still arriving');
  s.peer.receiveRelay(wire.at(-1));
  await until(() => s.delivered.length === 2, 'the message is delivered');
  assert.equal(s.delivered[1].id, 21);
  assert.ok(s.progress.length - base >= reportedBeforeWhole);
});

test('progress: a held fragment that is retried is not reported again, and a record seen again is not progress', async () => {
  const message = { id: 22, data: 'q'.repeat(1_200_000) };
  const plain = await session();
  const baseline = plain.progress.length;
  await plain.feed((await plain.desk.records(message)).flat());
  await plain.barrier();
  const records = plain.progress.length - baseline;
  assert.ok(records >= 1);

  const s = await session();
  const free = remoteTransportAssemblyPool.capacity - remoteTransportAssemblyPool.usedBytes();
  assert.ok(remoteTransportAssemblyPool.tryReserve(free));
  const wire = (await s.desk.records(message)).flat();
  const base = s.progress.length;
  await s.feed(wire);
  await s.barrier();
  remoteTransportAssemblyPool.release(free);
  s.timers.run();
  await until(() => s.delivered.length === 2, 'delivered once room exists');
  assert.equal(
    s.progress.length - base,
    records,
    'every record once: the held one is not counted again when it is retried'
  );
  await s.feed(wire);
  await s.barrier();
  assert.equal(s.progress.length - base, records, 'a replayed record is not progress');
});

test('progress: the relay pong, an acknowledgement, a ping and a forged record are not progress', async () => {
  const s = await session();
  await s.peer.send({ id: 23 });
  const base = s.progress.length;
  await s.feed(
    [await s.desk.control(remoteTransportAck(1))],
    undefined,
    () => s.peer.diagnostics().outstandingBytes === 0
  );
  s.peer.receiveRelay(await s.desk.control(remoteTransportPing(7)));
  const forged = (await s.desk.records({ id: 24, data: 'x' })).flat().map((raw) => {
    const copy = new Uint8Array(raw);
    copy[copy.length - 1] ^= 0xff;
    return copy;
  });
  await s.feed(forged);
  await s.barrier();
  assert.equal(s.progress.length, base, 'only authenticated records of the application count');
});

test('settled: resolves once the receive work already accepted has been processed', async () => {
  const s = await session();
  const wire = (await s.desk.records({ id: 25, data: 'z'.repeat(200_000) })).flat();
  for (const raw of wire) s.peer.receiveRelay(raw);
  await s.peer.settled();
  assert.equal(s.delivered.at(-1).id, 25, 'everything accepted before the call has been delivered when it resolves');
});

test('an offer and its candidate are taken up while the records received before them are still being opened', async () => {
  const s = await session();
  const previous = FakePeer.last;
  let open;
  const opening = new Promise((resolve) => (open = resolve));
  const { channel } = s.client;
  const decrypt = channel.decryptJson.bind(channel);
  channel.decryptJson = (box) => opening.then(() => decrypt(box));

  const kept = [];
  for (let id = 30; id < 34; id += 1) kept.push(await s.desk.records({ id }));
  s.desk.server.registerControlLane(LANE);
  const candidate = { candidate: 'candidate:1 1 udp 1 192.168.0.2 4000 typ host', sdpMid: '0', sdpMLineIndex: 0 };
  await s.feed([
    kept,
    await s.desk.control({
      ...s.desk.ref(),
      t: 'offer',
      sdp: sdpWith(FP),
      fingerprints: [{ algorithm: 'sha-256', value: FP }],
      iceServers: [],
    }),
    await s.desk.control({ ...s.desk.ref(), t: 'candidate', candidate }),
  ]);
  await until(() => FakePeer.last !== previous && FakePeer.last.added.length === 1, 'the offer and its candidate');
  await expectOn(s, s.relay.sent, relayLane, (d) => d.controls.some((c) => c.t === 'answer'), 'the answer');
  assert.equal(s.delivered.length, 1, 'none of the records is open yet');

  open();
  await s.peer.settled();
  assert.deepEqual(
    s.delivered.slice(1).map((payload) => payload.id),
    [30, 31, 32, 33],
    'the records follow, once and in order'
  );
  assert.deepEqual(s.fatal, []);
});

test('departure: admission is not departure — the receipt waits for the carrier to be handed the records and to report nothing buffered', async () => {
  const s = await session();
  const state = async (promise) =>
    Promise.race([
      promise.then(
        () => 'left',
        () => 'failed'
      ),
      new Promise((r) => setImmediate(() => r('pending'))),
    ]);
  s.relay.bufferedAmount = 10_000_000; // the carrier is full: the message is admitted but cannot be handed
  const { departed } = await s.peer.sendDeparting({ id: 30 });
  assert.equal(await state(departed), 'pending', 'admitted (sealed and queued) is not left');
  const before = s.relay.sent.length;
  s.relay.bufferedAmount = 4_096; // room for the records, and the carrier still holds bytes once they are handed
  s.timers.run();
  await until(() => s.relay.sent.length > before, 'the records are handed to the carrier');
  s.timers.run();
  assert.equal(await state(departed), 'pending', 'handed to a carrier that still holds it is not left');
  s.relay.bufferedAmount = 0;
  s.timers.run();
  assert.equal(await state(departed), 'left', 'the carrier reports nothing buffered: the write left');
});

test('departure: a session that ends first never reports the message as left', async () => {
  const s = await session();
  const state = async (promise) =>
    Promise.race([
      promise.then(
        () => 'left',
        () => 'failed'
      ),
      new Promise((r) => setImmediate(() => r('pending'))),
    ]);
  s.relay.bufferedAmount = 10_000_000;
  const { departed } = await s.peer.sendDeparting({ id: 31 });
  await s.peer.suspend();
  assert.equal(await state(departed), 'failed');
});

/** The relay socket as a first-in first-out buffer: `ahead` bytes of earlier traffic sit in it already, everything the peer hands it
 *  queues behind, and `leave(n)` lets n bytes go out of the front. */
function fifo(s, ahead = 0) {
  const total = () => s.relay.sent.reduce((sum, bytes) => sum + bytes.byteLength, 0);
  const base = total();
  const model = { left: 0, total: () => total() - base };
  Object.defineProperty(s.relay, 'bufferedAmount', {
    configurable: true,
    get: () => ahead + total() - base - model.left,
  });
  model.leave = (bytes) => {
    model.left += bytes;
  };
  model.ahead = ahead;
  return model;
}
const settledState = (promise) =>
  Promise.race([
    promise.then(
      () => 'left',
      () => 'failed'
    ),
    new Promise((r) => setImmediate(() => r('pending'))),
  ]);

test('departure: later traffic never postpones it — the probe has left once the buffer holds no more than what was sent after it', async () => {
  const s = await session();
  const buffer = fifo(s);
  const { departed } = await s.peer.sendDeparting({ id: 40 });
  const probeEnd = buffer.total();
  assert.ok(probeEnd > 0, 'the probe was handed to the carrier');
  s.timers.run();
  assert.equal(await settledState(departed), 'pending', 'it is still in the buffer');
  await s.peer.send({ id: 41, data: 'later'.repeat(100) }); // steady traffic behind it
  s.timers.run();
  assert.equal(await settledState(departed), 'pending');
  buffer.leave(probeEnd); // the probe leaves; what was sent after it is still queued, and the buffer is not empty
  assert.ok(s.relay.bufferedAmount > 0);
  s.timers.run();
  assert.equal(
    await settledState(departed),
    'left',
    'a buffer that stays above zero with later traffic does not hold the probe'
  );
});

test('departure: a probe still behind earlier unsent bytes has not left, however much is sent after it', async () => {
  const s = await session();
  const buffer = fifo(s, 20_000);
  const { departed } = await s.peer.sendDeparting({ id: 42 });
  const probeEnd = buffer.ahead + buffer.total();
  await s.peer.send({ id: 43, data: 'x'.repeat(500) });
  s.timers.run();
  assert.equal(await settledState(departed), 'pending');
  buffer.leave(10_000); // the earlier bytes are draining; the probe is still among them
  s.timers.run();
  assert.equal(await settledState(departed), 'pending', 'more bytes in the buffer than were sent after the probe');
  buffer.leave(probeEnd - 10_000);
  s.timers.run();
  assert.equal(await settledState(departed), 'left');
});

test('departure: several probes with traffic between them resolve in order, each when its own bytes have left', async () => {
  const s = await session();
  const buffer = fifo(s);
  const order = [];
  const probe = async (id) => {
    const { departed } = await s.peer.sendDeparting({ id });
    const end = buffer.total();
    departed.then(
      () => order.push(id),
      () => order.push(`failed ${id}`)
    );
    return end;
  };
  const first = await probe(50);
  await s.peer.send({ id: 51, data: 'y'.repeat(300) });
  const second = await probe(52);
  await s.peer.send({ id: 53, data: 'z'.repeat(300) });
  const flush = async () => {
    s.timers.run();
    await new Promise((r) => setImmediate(r));
  };
  buffer.leave(first - 1);
  await flush();
  assert.deepEqual(order, []);
  buffer.leave(1);
  await flush();
  assert.deepEqual(order, [50]);
  buffer.leave(second - first);
  await flush();
  assert.deepEqual(order, [50, 52]);
});

test('departure: a carrier switch mid-request — the request has not left while an earlier fragment is still buffered on the relay', async () => {
  const s = await session();
  const link = await connectDirect(s);
  const buffer = fifo(s);
  // The second fragment is held in sealing until the direct path is promoted, so the first goes out on the relay.
  const channel = s.client.channel;
  const seal = channel.encryptBinary.bind(channel);
  let release;
  const gate = new Promise((resolve) => (release = resolve));
  let calls = 0;
  channel.encryptBinary = async (payload) => {
    calls += 1;
    if (calls === 2) await gate;
    return seal(payload);
  };
  const sending = s.peer.sendDeparting({ id: 60, method: 'upload', data: 'x'.repeat(1_500_000) });
  await until(() => buffer.total() > 0, 'the first fragment is handed to the relay');
  await pongDirect(s, link);
  assert.equal(s.peer.diagnostics().path, 'direct');
  release();
  const { departed } = await sending;
  assert.ok(link.app.bufferedAmount > 0, 'the last fragment went on the direct carrier');
  link.app.bufferedAmount = 0;
  link.app.onbufferedamountlow?.();
  s.timers.run();
  assert.equal(
    await settledState(departed),
    'pending',
    'the direct carrier is empty but the first fragment is still in the relay buffer'
  );
  buffer.leave(buffer.total());
  s.timers.run();
  assert.equal(await settledState(departed), 'left');
});

test('departure: closing the direct carrier fails the claims on it at once', async () => {
  const s = await session();
  const link = await connectDirect(s);
  await pongDirect(s, link);
  const { departed } = await s.peer.sendDeparting({ id: 61, method: 'x' });
  assert.ok(link.app.bufferedAmount > 0);
  assert.equal(await settledState(departed), 'pending');
  await s.feed([await s.desk.control({ ...s.desk.ref(), t: 'close', reason: 'stall' })]);
  await s.barrier();
  assert.equal(await settledState(departed), 'failed', 'its bytes did not leave, and no timer has run to find out');
});

test('held signals: no RTCPeerConnection is made until the page releases the offer, then the offer is answered in order', async () => {
  let release;
  const s = await session({ holdSignals: new Promise((resolve) => (release = resolve)) });
  s.desk.server.registerControlLane(LANE);
  const before = FakePeer.last;
  await s.feed([
    await s.desk.control({
      ...s.desk.ref(),
      t: 'offer',
      sdp: sdpWith(FP),
      fingerprints: [{ algorithm: 'sha-256', value: FP }],
      iceServers: [{ urls: ['turn:turn.example:3478'], username: 'u', credential: 'secret' }],
    }),
  ]);
  await s.barrier();
  assert.equal(FakePeer.last, before, 'the first screen does not wait on the first RTCPeerConnection');
  assert.ok(!s.desk.controls.some((c) => c.t === 'answer'));
  release();
  await expectOn(
    s,
    s.relay.sent,
    relayLane,
    (d) => d.controls.some((c) => c.t === 'answer'),
    'the answer after release'
  );
  assert.notEqual(FakePeer.last, before);
});

test('held signals: a rejected hold still releases the offer', async () => {
  let fail;
  const s = await session({ holdSignals: new Promise((_, reject) => (fail = reject)) });
  s.desk.server.registerControlLane(LANE);
  await s.feed([
    await s.desk.control({
      ...s.desk.ref(),
      t: 'offer',
      sdp: sdpWith(FP),
      fingerprints: [{ algorithm: 'sha-256', value: FP }],
      iceServers: [],
    }),
  ]);
  await s.barrier();
  fail(new Error('x'));
  await expectOn(
    s,
    s.relay.sent,
    relayLane,
    (d) => d.controls.some((c) => c.t === 'answer'),
    'the answer after rejection'
  );
});

test('held signals: a suspension while the offer waits still tells the PC which connection to drop', async () => {
  const s = await session({ holdSignals: new Promise(() => {}) });
  s.desk.server.registerControlLane(LANE);
  await s.feed([
    await s.desk.control({
      ...s.desk.ref(),
      t: 'offer',
      sdp: sdpWith(FP),
      fingerprints: [{ algorithm: 'sha-256', value: FP }],
      iceServers: [],
    }),
  ]);
  await s.barrier();
  const suspended = s.peer.suspend();
  await expectOn(
    s,
    s.relay.sent,
    relayLane,
    (d) => d.controls.some((c) => c.t === 'close' && c.reason === 'suspended' && c.connectionId === CONN),
    'close{suspended} naming the held offer'
  );
  await suspended;
});

test('held signals: a createPeer that throws on release ends the session instead of escaping', async () => {
  let release;
  const s = await session({
    holdSignals: new Promise((resolve) => (release = resolve)),
    createPeer: () => {
      throw new Error('no peer');
    },
  });
  s.desk.server.registerControlLane(LANE);
  const unhandled = [];
  const onUnhandled = (e) => unhandled.push(e);
  process.on('unhandledRejection', onUnhandled);
  await s.feed([
    await s.desk.control({
      ...s.desk.ref(),
      t: 'offer',
      sdp: sdpWith(FP),
      fingerprints: [{ algorithm: 'sha-256', value: FP }],
      iceServers: [],
    }),
  ]);
  await s.barrier();
  release();
  await until(() => s.fatal.length > 0, 'fatal() after the failed release');
  await new Promise((resolve) => setImmediate(resolve));
  process.off('unhandledRejection', onUnhandled);
  assert.equal(unhandled.length, 0);
  assert.match(s.fatal[0].message, /no peer/);
});
