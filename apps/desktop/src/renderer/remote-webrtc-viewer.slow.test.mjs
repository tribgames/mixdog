import assert from 'node:assert/strict';
import test from 'node:test';

import {
  parseRemoteWebrtcClientSignal,
  parseRemoteWebrtcDesktopSignal,
  readRemoteWebrtcDesktopSignal,
} from '../shared/remote-webrtc.ts';
import { generateSecureDesktopControllerKey } from '../shared/secure-desktop-grant.ts';
import { createRemoteBrowserInputQueue } from './remote-browser-input.ts';
import { createRemoteWebrtcViewer } from './remote-webrtc-viewer.ts';
import { routeRemoteInput } from './use-remote-webrtc.ts';

const hex = (byte) => Array.from({ length: 32 }, () => byte).join(':');
const DESKTOP_FP = { algorithm: 'sha-256', value: hex('AB') };
const PHONE_FP = { algorithm: 'sha-256', value: hex('CD') };
const sdp = (fp) => `v=0\r\no=- 1 2 IN IP4 127.0.0.1\r\ns=-\r\na=fingerprint:${fp.algorithm} ${fp.value}\r\n`;
const source = { kind: 'browser', sessionId: 's1' };
const geometry = (generation = 1) => ({
  generation,
  cssWidth: 1280,
  cssHeight: 720,
  deviceScaleFactor: 1,
  pixelWidth: 1280,
  pixelHeight: 720,
});
const id = (n) => `conn${String(n).padStart(16, '0')}`;
const turn = [{ urls: ['turns:turn.mixdog.test:443?transport=tcp'], username: 'u', credential: 'c' }];
const offerBody = (generation, extra = {}) => ({
  v: 1,
  source,
  type: 'offer',
  connectionId: id(generation),
  generation,
  sdp: sdp(DESKTOP_FP),
  fingerprints: [DESKTOP_FP],
  iceServers: turn,
  iceTransportPolicy: 'all',
  geometry: geometry(),
  inputEpoch: 1,
  ...extra,
});
const offer = (generation, extra = {}) => parseRemoteWebrtcDesktopSignal(offerBody(generation, extra));
const signal = (generation, body) =>
  parseRemoteWebrtcDesktopSignal({ v: 1, source, connectionId: id(generation), generation, ...body });
const tick = () => new Promise((resolve) => setTimeout(resolve, 0));
const settle = async () => {
  for (let index = 0; index < 8; index += 1) await tick();
};

class FakeChannel {
  constructor() {
    this.label = 'mixdog-input';
    this.readyState = 'open';
    this.sent = [];
  }
  send(text) {
    if (this.readyState !== 'open') throw new Error('channel closed');
    this.sent.push(JSON.parse(text));
  }
  close() {
    this.readyState = 'closed';
  }
}

class FakePeer {
  constructor(configuration, peers) {
    this.configuration = configuration;
    this.added = [];
    this.connectionState = 'new';
    this.iceConnectionState = 'new';
    this.closed = false;
    this.report = new Map();
    peers.push(this);
  }
  async setRemoteDescription(description) {
    this.remote = description;
  }
  async createAnswer() {
    return { type: 'answer', sdp: sdp(PHONE_FP) };
  }
  async setLocalDescription(description) {
    this.localDescription = description;
  }
  async addIceCandidate(candidate) {
    this.added.push(candidate);
  }
  async getStats() {
    return this.report;
  }
  close() {
    this.closed = true;
  }
  /** DTLS up with `certificate` as the peer's; the channel and track arrive. */
  connect(certificate = DESKTOP_FP) {
    this.report.set('t', { id: 't', type: 'transport', dtlsState: 'connected', remoteCertificateId: 'rc' });
    this.report.set('rc', {
      id: 'rc',
      type: 'certificate',
      fingerprint: certificate.value,
      fingerprintAlgorithm: certificate.algorithm,
    });
    this.channel = new FakeChannel();
    this.ondatachannel({ channel: this.channel });
    this.ontrack({ receiver: { jitterBufferTarget: null }, streams: ['stream'], track: {} });
    this.connectionState = 'connected';
    this.iceConnectionState = 'connected';
    this.onconnectionstatechange();
  }
}

/** A viewer wired to a pipelined relay queue, with every wire event in order. */
function harness({ documentId = 'p1:0', holdClose = false, refuse = null, extra = {} } = {}) {
  const wire = [];
  const heldCloses = [];
  const peers = [];
  const failures = [];
  const timers = [];
  const relayGates = [];
  const queue = createRemoteBrowserInputQueue({
    send: (input, order) => {
      wire.push({ relay: input.type, phase: input.phase, seq: order?.seq });
      return new Promise((resolve, reject) => relayGates.push({ resolve, reject }));
    },
    pipelined: () => true,
    failure: (message) => failures.push(message),
    settled() {},
    streamId: 'stream-0000000000000000',
  });
  let interval = null;
  let dropped = 0;
  const streams = [];
  const clock = { now: 1_000 };
  const viewer = createRemoteWebrtcViewer({
    source,
    signal: async (body) => {
      wire.push({ signal: body.type, ...body });
      if (holdClose && body.type === 'close') await new Promise((resolve) => heldCloses.push(resolve));
      if (refuse === body.type) throw new Error(`${body.type} refused`);
    },
    fence: (work) => queue.fence(work),
    createPeer: (configuration) => new FakePeer(configuration, peers),
    receiveCodecs: () => ['video/VP8', 'video/H264'],
    documentId: () => documentId,
    dropInput: () => {
      dropped += 1;
    },
    changed() {},
    stream: (stream) => streams.push(stream),
    failure: (message) => failures.push(message),
    statsIntervalMs: 2_000,
    log() {},
    ...extra,
    now: () => clock.now,
    timers: {
      setTimeout: (callback, ms) => {
        timers.push({ callback, ms });
        return timers.length;
      },
      clearTimeout() {},
      setInterval: (callback) => {
        interval = callback;
        return 0;
      },
      clearInterval() {},
    },
  });
  const route = (control) => routeRemoteInput(viewer, queue, control, (message) => failures.push(message));
  return {
    viewer,
    queue,
    wire,
    peers,
    failures,
    timers,
    streams,
    clock,
    route,
    interval: () => interval?.(),
    signals: (type) => wire.filter((entry) => entry.signal === type),
    answerRelay: () => {
      for (const gate of relayGates.splice(0)) gate.resolve();
    },
    releaseClose: () => {
      for (const resolve of heldCloses.splice(0)) resolve();
    },
    dropped: () => dropped,
  };
}

const click = (phase, documentId = 'p1:0') => ({
  type: 'pointer',
  phase,
  x: 10,
  y: 20,
  button: phase === 'mouseMoved' ? 'none' : 'left',
  buttons: phase === 'mousePressed' ? 1 : 0,
  modifiers: 0,
  clickCount: 1,
  documentId,
});

/** Offer → answer → DTLS verified → a frame at the locked size → media-ready. */
async function connect(h, generation = 1) {
  h.viewer.start();
  h.viewer.handle(offer(generation));
  await settle();
  h.peers.at(-1).connect();
  await settle();
  h.viewer.framePresented({ width: 1280, height: 720 });
  await settle();
}

test('the offer is answered direct-first with this side’s fingerprints; early candidates of every type wait', async () => {
  const h = harness();
  h.viewer.start();
  assert.deepEqual(h.signals('ready')[0].receiveCodecs, ['video/VP8', 'video/H264']);
  h.viewer.handle(offer(1));
  // Candidates before the remote description is set wait for it: a host
  // (mDNS name), a server-reflexive and a relay one.
  for (const line of [
    'candidate:1 1 udp 2122260223 0a1b2c3d-4e5f-4061-8172-839405162738.local 54321 typ host generation 0',
    'candidate:2 1 udp 1686052607 198.51.100.4 40000 typ srflx raddr 0.0.0.0 rport 0 generation 0',
    'candidate:3 1 udp 1 203.0.113.9 3478 typ relay',
  ]) {
    h.viewer.handle(signal(1, { type: 'candidate', candidate: { candidate: line, sdpMid: '0' } }));
  }
  await settle();
  const peer = h.peers[0];
  assert.equal(peer.configuration.iceTransportPolicy, 'all', 'direct pairs first, the TURN server as the fallback');
  assert.deepEqual(peer.configuration.iceServers, turn);
  assert.equal(peer.remote.sdp, sdp(DESKTOP_FP));
  assert.equal(peer.added.length, 3, 'the queued candidates were added after the description');
  const [answer] = h.signals('answer');
  assert.deepEqual(answer.fingerprints, [PHONE_FP]);
  assert.equal(answer.connectionId, id(1));
  assert.deepEqual(
    h.signals('geometry-ack').map((entry) => entry.geometryGeneration),
    [1]
  );
  assert.equal(h.viewer.state, 'negotiating');
});

test('a STUN-only or server-less offer still builds a peer; an older host’s relay policy is applied as sent', async () => {
  for (const iceServers of [[{ urls: ['stun:stun.mixdog.test:3478'] }], []]) {
    const h = harness();
    h.viewer.start();
    h.viewer.handle(offer(1, { iceServers }));
    await settle();
    assert.deepEqual(h.peers[0].configuration, { iceServers, iceTransportPolicy: 'all' });
    assert.equal(h.signals('answer').length, 1);
  }
  const older = harness();
  older.viewer.start();
  older.viewer.handle(offer(1, { iceTransportPolicy: 'relay' }));
  await settle();
  assert.equal(older.peers[0].configuration.iceTransportPolicy, 'relay');
  // Malformed policies and candidates never reach a peer.
  assert.equal(readRemoteWebrtcDesktopSignal(offerBody(1, { iceTransportPolicy: undefined })), null);
  assert.equal(readRemoteWebrtcDesktopSignal(offerBody(1, { iceTransportPolicy: 'none' })), null);
  assert.equal(
    readRemoteWebrtcDesktopSignal({
      v: 1,
      source,
      connectionId: id(1),
      generation: 1,
      type: 'candidate',
      candidate: { candidate: 'candidate:1 1 udp 1 203.0.113.9 3478 typ relay\r\na=x', sdpMid: '0' },
    }),
    null
  );
});

test('ICE that finds no working pair falls back to the JPEG view; relay input works again', async () => {
  const h = harness();
  h.viewer.start();
  h.viewer.handle(offer(1));
  await settle();
  const peer = h.peers[0];
  peer.connectionState = 'failed';
  peer.iceConnectionState = 'failed';
  peer.onconnectionstatechange();
  await settle();
  assert.equal(h.signals('close').at(-1).reason, 'ice-failed');
  assert.equal(peer.closed, true);
  assert.equal(h.viewer.owner, 'relay');
  assert.notEqual(h.viewer.state, 'webrtc');
  // The desktop answers with its close: the JPEG view stays, no timer retry.
  h.viewer.handle(signal(1, { type: 'close', reason: 'ice-failed' }));
  assert.equal(h.viewer.state, 'cooldown');
  h.route(click('mousePressed'));
  await settle();
  assert.equal(h.wire.at(-1).relay, 'pointer');
});

test('stale generations are ignored; a newer offer supersedes the old peer', async () => {
  const h = harness();
  await connect(h, 2);
  const before = h.wire.length;
  h.viewer.handle(offer(1));
  h.viewer.handle(signal(1, { type: 'promote', inputEpoch: 9, geometryGeneration: 1 }));
  h.viewer.handle(signal(1, { type: 'close', reason: 'superseded' }));
  h.viewer.handle(signal(2, { type: 'candidate', candidate: null }));
  await settle();
  assert.equal(h.peers.length, 1, 'no peer for the stale offer');
  assert.equal(h.viewer.owner, 'relay', 'the stale promote moved nothing');
  assert.equal(h.viewer.state, 'connected');
  assert.equal(h.wire.length, before);
  assert.deepEqual(h.peers[0].added, [null], 'end of candidates of the current connection');

  h.viewer.handle(offer(3));
  await settle();
  assert.equal(h.peers[0].closed, true);
  assert.equal(h.peers.length, 2);
  assert.equal(h.viewer.state, 'negotiating');
});

test('a peer certificate other than the signaled one closes with fingerprint-mismatch; JPEG keeps input', async () => {
  const h = harness();
  h.viewer.start();
  h.viewer.handle(offer(1));
  await settle();
  h.peers[0].connect({ algorithm: 'sha-256', value: hex('EE') });
  await settle();
  const [close] = h.signals('close');
  assert.equal(close.reason, 'fingerprint-mismatch');
  assert.equal(h.peers[0].closed, true);
  assert.equal(h.viewer.state, 'cooldown');
  assert.equal(h.signals('media-ready').length, 0);
  h.route(click('mousePressed'));
  await settle();
  assert.deepEqual(h.wire.at(-1), { relay: 'pointer', phase: 'mousePressed', seq: 1 });
});

test('promotion barrier: promote-ack follows the answered relay input; channel input streams with rising seq', async () => {
  const h = harness();
  await connect(h);
  // A tap on the relay still waiting for its replies.
  h.route(click('mouseMoved'));
  h.route(click('mousePressed'));
  await settle();
  h.viewer.handle(signal(1, { type: 'promote', inputEpoch: 2, geometryGeneration: 1 }));
  assert.equal(h.viewer.owner, 'channel');
  assert.equal(h.viewer.showsVideo, true);
  // Input from now on rides the channel at once, not the relay.
  await h.route(click('mouseReleased'));
  await h.route({ type: 'text', text: 'a', documentId: 'p1:0' });
  await settle();
  assert.equal(h.signals('promote-ack').length, 0, 'the relay input is unanswered');
  h.answerRelay();
  await settle();
  const ack = h.signals('promote-ack')[0];
  assert.equal(ack.inputEpoch, 2);
  const order = h.wire.map((entry) => entry.relay ?? entry.signal);
  assert.ok(order.lastIndexOf('pointer') < order.indexOf('promote-ack'), 'after the last relay input');
  const channel = h.peers[0].channel.sent.filter((message) => message.kind === 'input');
  assert.deepEqual(
    channel.map(({ epoch, seq, geometryGeneration, control }) => [epoch, seq, geometryGeneration, control.type]),
    [
      [2, 1, 1, 'pointer'],
      [2, 2, 1, 'text'],
    ]
  );
  assert.equal(h.wire.filter((entry) => entry.relay).length, 2, 'nothing went to both paths');
  assert.equal(h.viewer.state, 'webrtc');
  // Navigation is not page input: it stays on the relay.
  h.route({ type: 'reload' });
  await settle();
  assert.equal(h.wire.at(-1).relay, 'reload');
});

test('demotion drops unsent input, acks before the next relay input, and replays nothing', async () => {
  const h = harness();
  await connect(h);
  h.viewer.handle(signal(1, { type: 'promote', inputEpoch: 2, geometryGeneration: 1 }));
  await settle();
  await h.route(click('mousePressed'));
  const channelBefore = h.peers[0].channel.sent.length;
  h.viewer.handle(signal(1, { type: 'demote', inputEpoch: 3, reason: 'channel-failed' }));
  assert.equal(h.dropped(), 1, 'coalesced and held input dropped');
  assert.equal(h.viewer.owner, 'relay');
  // Typing right after: waits for the ack, then rides the relay once.
  h.route({ type: 'text', text: 'b', documentId: 'p1:0' });
  await settle();
  const order = h.wire.map((entry) => entry.relay ?? entry.signal);
  const ackAt = order.indexOf('demote-ack');
  assert.ok(ackAt >= 0);
  assert.equal(h.signals('demote-ack')[0].inputEpoch, 3);
  assert.deepEqual(order.slice(ackAt + 1), ['text']);
  assert.equal(h.peers[0].channel.sent.length, channelBefore, 'nothing more on the channel');
  assert.equal(h.wire.filter((entry) => entry.relay === 'pointer').length, 0, 'the channel press is not replayed');
  // The video stays the picture until the JPEG view shows a frame again.
  assert.equal(h.viewer.showsVideo, true);
  h.viewer.relayPresented();
  assert.equal(h.viewer.showsVideo, false);
  assert.equal(h.peers[0].closed, true);
  // The desktop answers the ack with the connection's close; until then no ready.
  assert.equal(h.viewer.state, 'demoting');
  h.viewer.start();
  assert.equal(h.signals('ready').length, 1);
  // retryAfterMs 0: another attempt is welcome, with the next relay frame.
  h.viewer.handle(signal(1, { type: 'close', reason: 'channel-failed', retryAfterMs: 0 }));
  assert.equal(h.viewer.state, 'relay');
  assert.equal(h.signals('ready').length, 1, 'not at once');
  h.viewer.start();
  assert.equal(h.signals('ready').length, 2);
});

const screenSource = { kind: 'screen', screenId: 'screen-1' };
async function connectScreen(h, generation = 1) {
  h.viewer.start();
  h.viewer.handle(offer(generation, { source: screenSource }));
  await settle();
  h.peers.at(-1).connect();
  await settle();
}

test('leaving a screen reports the start that left, before an offer and after its peer closes', async () => {
  const h = harness({ extra: { source: screenSource } });
  h.viewer.start();
  const first = h.signals('ready').at(-1).viewerAttempt;
  assert.ok(Number.isSafeInteger(first));
  h.viewer.stop(true);
  h.viewer.stop(true);
  assert.deepEqual(
    h.signals('close').map(({ signal: _, ...body }) => parseRemoteWebrtcClientSignal(body)),
    [{ v: 1, source: screenSource, type: 'close', reason: 'viewer-left', viewerAttempt: first }]
  );

  await connectScreen(h);
  const second = h.signals('ready').at(-1).viewerAttempt;
  assert.ok(second > first);
  h.viewer.handle(signal(1, { source: screenSource, type: 'close', reason: 'ice-failed' }));
  assert.equal(h.peers[0].closed, true);
  h.viewer.dispose(true);
  const { signal: _, ...left } = h.signals('close').at(-1);
  assert.deepEqual(parseRemoteWebrtcClientSignal(left), {
    v: 1,
    source: screenSource,
    type: 'close',
    reason: 'viewer-left',
    viewerAttempt: second,
    connectionId: id(1),
    generation: 1,
  });
});

test('helper messages go over the verified channel of a screen source only, and never queue', async () => {
  const { publicKey } = await generateSecureDesktopControllerKey();
  const b64 = (bytes, byte) => Buffer.alloc(bytes, byte).toString('base64');
  const install = { v: 1, kind: 'screen-helper-install', publicKey };
  const grant = { v: 1, kind: 'screen-helper-grant', epoch: 3, challenge: b64(16, 2), signature: b64(64, 3) };
  const h = harness({ extra: { source: screenSource } });
  assert.equal(h.viewer.sendHelperMessage(install), false, 'no connection yet');
  assert.equal(h.viewer.videoEpoch, null);
  await connectScreen(h);
  const channel = h.peers[0].channel;
  const helper = () => channel.sent.filter((message) => message.kind.startsWith('screen-helper'));

  assert.equal(h.viewer.sendHelperMessage(install), true);
  assert.equal(h.viewer.sendHelperMessage(grant), true);
  assert.deepEqual(helper(), [install, grant]);

  // The run epoch is the newest announced; an older announcement does not move it.
  channel.onmessage({ data: JSON.stringify({ v: 1, kind: 'screen-video', epoch: 3, path: 'helper' }) });
  assert.equal(h.viewer.videoEpoch, 3);
  channel.onmessage({ data: JSON.stringify({ v: 1, kind: 'screen-video', epoch: 2, path: 'capture' }) });
  assert.equal(h.viewer.videoEpoch, 3);

  h.viewer.stop();
  assert.equal(h.viewer.videoEpoch, null, 'a new session announces its own runs');
  assert.equal(h.viewer.sendHelperMessage(grant), false, 'a stopped viewer has no channel to send on');
  assert.equal(helper().length, 2);

  // A connection whose certificate does not match the desktop's carries nothing.
  const forged = harness({ extra: { source: screenSource } });
  forged.viewer.start();
  forged.viewer.handle(offer(1, { source: screenSource }));
  await settle();
  forged.peers[0].connect({ algorithm: DESKTOP_FP.algorithm, value: PHONE_FP.value });
  await settle();
  assert.equal(forged.viewer.sendHelperMessage(grant), false);
  assert.equal(forged.peers[0].channel.sent.filter((message) => message.kind.startsWith('screen-helper')).length, 0);

  // A browser source has no helper.
  const browser = harness();
  await connect(browser);
  assert.equal(browser.viewer.sendHelperMessage(install), false);
});

test('a malformed helper message is refused before it reaches the channel', async () => {
  const h = harness({ extra: { source: screenSource } });
  await connectScreen(h);
  const channel = h.peers[0].channel;
  const before = channel.sent.length;
  assert.equal(h.viewer.sendHelperMessage({ v: 1, kind: 'screen-helper-install', publicKey: 'short' }), false);
  assert.equal(
    h.viewer.sendHelperMessage({ v: 1, kind: 'screen-helper-grant', epoch: 1, challenge: 'x', signature: 'y' }),
    false
  );
  assert.equal(channel.sent.length, before);
  assert.equal(channel.readyState, 'open', 'the connection is not failed by it');
  assert.equal(
    h.viewer.sendHelperMessage({
      v: 1,
      kind: 'screen-helper-install',
      publicKey: (await generateSecureDesktopControllerKey()).publicKey,
    }),
    true
  );
});

test('a helper challenge reaches the callback for a screen source, current session only', async () => {
  const b64 = (byte) => Buffer.alloc(16, byte).toString('base64');
  const message = (epoch) => ({
    data: JSON.stringify({ v: 1, kind: 'screen-helper-challenge', epoch, nonce: b64(1), challenge: b64(2) }),
  });
  const seen = [];
  const h = harness({ extra: { source: screenSource, screenHelperChallenge: (challenge) => seen.push(challenge) } });
  await connectScreen(h);
  const channel = h.peers[0].channel;
  channel.onmessage(message(4));
  channel.onmessage({
    data: JSON.stringify({ v: 1, kind: 'screen-helper-challenge', epoch: 4, nonce: 'bad', challenge: b64(2) }),
  });
  assert.deepEqual(seen, [{ epoch: 4, nonce: b64(1), challenge: b64(2) }], 'the malformed one is dropped');

  const lingering = channel.onmessage;
  h.viewer.stop();
  lingering?.(message(5));
  assert.equal(seen.length, 1, 'a session that has ended is not answered');

  const browserSeen = [];
  const browser = harness({ extra: { screenHelperChallenge: (challenge) => browserSeen.push(challenge) } });
  await connect(browser);
  browser.peers[0].channel.onmessage(message(1));
  assert.deepEqual(browserSeen, []);
});

test('a rejected channel ack is final for that input only; later input still streams', async () => {
  const h = harness();
  await connect(h);
  h.viewer.handle(signal(1, { type: 'promote', inputEpoch: 2, geometryGeneration: 1 }));
  h.answerRelay();
  await settle();
  await h.route({ type: 'text', text: 'a', documentId: 'p1:0' });
  await h.route(click('mousePressed'));
  const channel = h.peers[0].channel;
  const ack = (seq, outcome) =>
    channel.onmessage({
      data: JSON.stringify({
        v: 1,
        kind: 'input-ack',
        epoch: 2,
        seq,
        outcome,
        sentAt: 1_000,
        queuedMs: 0,
        dispatchMs: 0,
      }),
    });
  ack(1, 'rejected');
  ack(2, 'applied');
  await h.route(click('mouseReleased'));
  assert.equal(h.viewer.owner, 'channel');
  assert.deepEqual(
    channel.sent.filter((message) => message.kind === 'input').map((message) => message.seq),
    [1, 2, 3]
  );
  assert.equal(h.failures.length, 1, 'the refused text is said once');
});

test('an undelivered promote-ack hands back instead of entering webrtc; a reconnect then offers again', async () => {
  const h = harness({ refuse: 'promote-ack' });
  await connect(h);
  h.viewer.handle(signal(1, { type: 'promote', inputEpoch: 2, geometryGeneration: 1 }));
  await h.route(click('mousePressed'));
  await settle();
  assert.notEqual(h.viewer.state, 'webrtc');
  assert.equal(h.signals('close').at(-1).reason, 'protocol-error');
  assert.equal(h.viewer.owner, 'relay', 'the close was answered: the relay owns input');
  assert.equal(h.viewer.state, 'cooldown');
  assert.equal(h.peers[0].closed, true);
  const relayBefore = h.wire.filter((entry) => entry.relay).length;
  assert.equal(relayBefore, 0, 'the channel press is not replayed on the relay');
  h.viewer.reconnected();
  h.viewer.start();
  assert.equal(h.signals('ready').length, 2, 'a fresh relay offers again');
});

test('a reconnect while the promote-ack is in flight ends the attempt without replaying input', async () => {
  const h = harness();
  await connect(h);
  // Relay input still unanswered holds the ack back.
  h.route(click('mouseMoved'));
  await settle();
  h.viewer.handle(signal(1, { type: 'promote', inputEpoch: 2, geometryGeneration: 1 }));
  await h.route(click('mousePressed'));
  assert.equal(h.viewer.state, 'promoting');
  const channelSent = h.peers[0].channel.sent.length;
  h.viewer.reconnected();
  assert.equal(h.viewer.state, 'relay');
  assert.equal(h.viewer.owner, 'relay');
  assert.equal(h.peers[0].closed, true);
  assert.equal(h.dropped(), 1);
  h.answerRelay();
  await settle();
  assert.equal(h.signals('promote-ack').length, 0, 'the ended attempt is not acknowledged');
  assert.equal(h.wire.filter((entry) => entry.relay === 'pointer').length, 1, 'only the earlier relay move');
  assert.equal(h.peers[0].channel.sent.length, channelSent);
  h.viewer.start();
  assert.equal(h.signals('ready').length, 2);
});

test('a channel failure while promoted holds input until the desktop demotes; no input is duplicated', async () => {
  const h = harness();
  await connect(h);
  h.viewer.handle(signal(1, { type: 'promote', inputEpoch: 2, geometryGeneration: 1 }));
  await settle();
  h.peers[0].channel.readyState = 'closed';
  h.peers[0].channel.onclose();
  await settle();
  assert.equal(h.signals('close').at(-1).reason, 'channel-failed');
  // The close call is answered (here at once) without a demotion: the desktop
  // no longer streams this viewer, so the relay owns input again.
  assert.equal(h.viewer.owner, 'relay');

  // The close call stays unanswered while the desktop demotes: input that
  // failed on the channel, and input meanwhile, is refused, not moved.
  const g = harness({ holdClose: true });
  await connect(g);
  g.viewer.handle(signal(1, { type: 'promote', inputEpoch: 2, geometryGeneration: 1 }));
  await settle();
  g.peers[0].channel.send = () => {
    throw new Error('closing');
  };
  const original = g.wire.length;
  await g.route(click('mousePressed'));
  await settle();
  assert.equal(g.signals('close').at(-1).reason, 'channel-failed');
  assert.equal(g.viewer.owner, 'held');
  await g.route({ type: 'text', text: 'pw', documentId: 'p1:0' });
  assert.equal(g.failures.filter((message) => /switching/.test(message)).length, 2, 'each refusal is said');
  assert.equal(g.wire.slice(original).filter((entry) => entry.relay).length, 0, 'not moved to the relay');
  g.viewer.handle(signal(1, { type: 'demote', inputEpoch: 3, reason: 'channel-failed' }));
  g.releaseClose();
  await settle();
  assert.equal(g.viewer.owner, 'relay');
  g.route(click('mousePressed'));
  await settle();
  assert.deepEqual(
    g.wire
      .slice(original)
      .flatMap((entry) => (entry.relay ? [entry.relay] : entry.signal === 'demote-ack' ? ['ack'] : [])),
    ['ack', 'pointer'],
    'only input made after the demotion, after its ack'
  );
});

test('regression: only a started viewer takes an offer; unstarted, stopped or disposed it opens no peer', async () => {
  const h = harness();
  h.viewer.handle(offer(1));
  await settle();
  assert.equal(h.peers.length, 0, 'never started: no peer');
  h.viewer.start();
  h.viewer.stop();
  h.viewer.handle(offer(2));
  await settle();
  assert.equal(h.peers.length, 0, 'stopped: no peer');
  assert.equal(h.signals('answer').length, 0, 'and no answer');
  h.viewer.start();
  h.viewer.handle(offer(3));
  await settle();
  assert.equal(h.peers.length, 1, 'started: the offer is taken');
  assert.equal(h.signals('answer').length, 1);
  h.viewer.dispose();
  h.viewer.handle(offer(4));
  await settle();
  assert.equal(h.peers.length, 1, 'disposed: no peer');
});

test('leaving a browser view says so before the channel closes, once, and why', async () => {
  for (const [leave, detail] of [
    [(viewer) => viewer.stop(), 'page-hidden'],
    [(viewer) => viewer.dispose(), 'panel-closed'],
  ]) {
    const h = harness();
    await connect(h);
    leave(h.viewer);
    assert.deepEqual(
      h.signals('close').map(({ signal: _, ...body }) => parseRemoteWebrtcClientSignal(body)),
      [{ v: 1, source, type: 'close', connectionId: id(1), generation: 1, reason: 'viewer-left', detail }]
    );
    assert.equal(h.peers[0].closed, true);
    h.viewer.dispose();
    assert.equal(h.signals('close').length, 1);
  }
  const idle = harness();
  idle.viewer.start();
  idle.viewer.dispose();
  assert.equal(idle.signals('close').length, 0, 'no connection to leave');
});

test('a page at rest repeats a media-ready the desktop dropped', async () => {
  const h = harness();
  await connect(h);
  assert.equal(h.signals('media-ready').length, 1);
  h.clock.now += 2_000;
  h.interval();
  assert.equal(h.signals('media-ready').length, 2, 'no further frame is presented to repeat it with');
});
