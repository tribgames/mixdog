import assert from 'node:assert/strict';
import test from 'node:test';

import { REMOTE_WEBRTC_SIGNAL_EVENT, REMOTE_WEBRTC_VERSION } from '../../shared/remote-webrtc.ts';
import { createRemoteWebrtcRelay, remoteWebrtcSignalIsBarrier } from './relay.ts';

const HEX = Array.from({ length: 32 }, () => 'AB').join(':');
const SDP = `v=0\r\no=- 1 2 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\na=fingerprint:sha-256 ${HEX}\r\n`;
const source = { kind: 'browser', sessionId: 's1' };
const ref = { v: REMOTE_WEBRTC_VERSION, source, connectionId: 'c'.repeat(22), generation: 1 };
const geometry = {
  generation: 1,
  cssWidth: 400,
  cssHeight: 300,
  deviceScaleFactor: 1,
  pixelWidth: 400,
  pixelHeight: 300,
};

function fixture({
  subscribed = true,
  screen = false,
  ice = [{ urls: 'turn:t.example:3478', username: 'u', credential: 'p' }],
  resolveIceServers = async () => ice,
} = {}) {
  const images = [];
  const forwarded = [];
  const sent = [];
  const left = [];
  const access = { subscribed, screen };
  const relay = createRemoteWebrtcRelay({
    subscribed: () => access.subscribed,
    awaitingFit: () => false,
    screenAuthorized: async () => access.screen,
    screenDisplays: async () => [
      { screenId: '1', label: 'Display', primary: true, pixelWidth: 1920, pixelHeight: 1080, scaleFactor: 1 },
    ],
    setImages: (clientId, sessionId, enabled) => images.push([clientId, sessionId, enabled]),
    resolveIceServers,
    forward: async (clientId, signal, servers) => forwarded.push([clientId, signal.type, servers]),
    viewerLeft: async (clientId, sourceKey) => left.push([clientId, sourceKey]),
    send: async (clientId, payload) => sent.push([clientId, payload]),
  });
  return { relay, images, forwarded, sent, left, access };
}

/** ICE resolutions the test settles one by one. */
function deferredIce() {
  const pending = [];
  const resolveIceServers = () => new Promise((resolve) => pending.push(resolve));
  const settle = (index) => pending[index]([{ urls: 'turn:t.example:3478', username: 'u', credential: 'p' }]);
  return { pending, resolveIceServers, settle };
}

const offer = {
  ...ref,
  type: 'offer',
  sdp: SDP,
  fingerprints: [{ algorithm: 'sha-256', value: HEX }],
  iceServers: [{ urls: ['turn:t.example:3478'], username: 'u', credential: 'p' }],
  iceTransportPolicy: 'all',
  geometry,
  inputEpoch: 1,
};

test('a signal is refused unless the client streams the source it names', () => {
  const f = fixture({ subscribed: false });
  assert.throws(
    () => f.relay.accept('c1', { v: REMOTE_WEBRTC_VERSION, source, type: 'ready', receiveCodecs: [] }),
    /not streamed/
  );
  assert.throws(() => fixture().relay.accept('c1', { type: 'ready' }), /invalid/);
});

test('ready is forwarded with freshly resolved ICE servers; only the ownership acks are barriers', async () => {
  const f = fixture();
  const ready = f.relay.accept('c1', { v: REMOTE_WEBRTC_VERSION, source, type: 'ready', receiveCodecs: ['video/VP8'] });
  await f.relay.forward('c1', ready);
  assert.deepEqual(f.forwarded, [['c1', 'ready', [{ urls: ['turn:t.example:3478'], username: 'u', credential: 'p' }]]]);
  assert.equal(remoteWebrtcSignalIsBarrier(ready), false);
  assert.equal(remoteWebrtcSignalIsBarrier({ type: 'promote-ack' }), true);
  assert.equal(remoteWebrtcSignalIsBarrier({ type: 'demote-ack' }), true);
});

test('a ready still resolving ICE when the viewer leaves is never forwarded', async () => {
  const readySignal = { v: REMOTE_WEBRTC_VERSION, source, type: 'ready', receiveCodecs: ['video/VP8'] };

  // The subscription ends and the departure completes while ICE resolves.
  const ice = deferredIce();
  const f = fixture({ resolveIceServers: ice.resolveIceServers });
  const pending = f.relay.forward('c1', f.relay.accept('c1', readySignal));
  f.access.subscribed = false;
  f.relay.viewerLeft('c1', 's1');
  ice.settle(0);
  await pending;
  assert.deepEqual(f.left, [['c1', 'browser:s1']]);
  assert.deepEqual(f.forwarded, [], 'the departed viewer is not recreated');

  // Left and streamed again meanwhile: the old attempt is still stale; the
  // new stream's own ready goes through.
  const again = deferredIce();
  const g = fixture({ resolveIceServers: again.resolveIceServers });
  const old = g.relay.forward('c1', g.relay.accept('c1', readySignal));
  g.relay.viewerLeft('c1', 's1');
  const fresh = g.relay.forward('c1', g.relay.accept('c1', readySignal));
  again.settle(1);
  await fresh;
  again.settle(0);
  await old;
  assert.deepEqual(
    g.forwarded.map(([, type]) => type),
    ['ready'],
    'only the current attempt is forwarded'
  );

  // A newer ready supersedes an older one whose ICE resolves later.
  const order = deferredIce();
  const h = fixture({ resolveIceServers: order.resolveIceServers });
  const first = h.relay.forward('c1', h.relay.accept('c1', readySignal));
  const second = h.relay.forward(
    'c1',
    h.relay.accept('c1', { ...readySignal, videoLimit: { maxWidth: 1000, maxHeight: 750 } })
  );
  order.settle(1);
  await second;
  order.settle(0);
  await first;
  assert.equal(h.forwarded.length, 1);

  // Unsubscribed without a departure yet: refused, not forwarded.
  const lapse = deferredIce();
  const u = fixture({ resolveIceServers: lapse.resolveIceServers });
  const lapsed = u.relay.forward('c1', u.relay.accept('c1', readySignal));
  u.access.subscribed = false;
  lapse.settle(0);
  await assert.rejects(lapsed, /not streamed/);
  assert.deepEqual(u.forwarded, []);

  // A screen grant revoked while ICE resolves.
  const screenIce = deferredIce();
  const s = fixture({ screen: true, resolveIceServers: screenIce.resolveIceServers });
  const screenReady = {
    v: REMOTE_WEBRTC_VERSION,
    source: { kind: 'screen', screenId: '1' },
    type: 'ready',
    receiveCodecs: ['video/VP8'],
  };
  const screenPending = s.relay.forward('c1', s.relay.accept('c1', screenReady));
  await new Promise((resolve) => setImmediate(resolve));
  s.access.screen = false;
  screenIce.settle(0);
  await assert.rejects(screenPending, /not allowed/);
  assert.deepEqual(s.forwarded, []);
});

test('screen readies whose authorization checks finish out of order: only the newer one is forwarded', async () => {
  const checks = [];
  const f = fixture();
  const relay = createRemoteWebrtcRelay({
    subscribed: () => true,
    awaitingFit: () => false,
    // The first check of each ready is held; later ones answer at once.
    screenAuthorized: () =>
      checks.length < 2 ? new Promise((resolve) => checks.push(resolve)) : Promise.resolve(true),
    screenDisplays: async () => [],
    setImages: () => {},
    resolveIceServers: async () => [{ urls: 'turn:t.example:3478', username: 'u', credential: 'p' }],
    forward: async (clientId, signal) => f.forwarded.push([clientId, signal.type, signal.videoLimit ?? null]),
    viewerLeft: async () => {},
    send: async () => {},
  });
  const screenSource = { kind: 'screen', screenId: '1' };
  const older = relay.forward(
    'c1',
    relay.accept('c1', { v: REMOTE_WEBRTC_VERSION, source: screenSource, type: 'ready', receiveCodecs: ['video/VP8'] })
  );
  const limit = { maxWidth: 1920, maxHeight: 1080 };
  const newer = relay.forward(
    'c1',
    relay.accept('c1', {
      v: REMOTE_WEBRTC_VERSION,
      source: screenSource,
      type: 'ready',
      receiveCodecs: ['video/VP8'],
      videoLimit: limit,
    })
  );
  assert.equal(checks.length, 2);
  checks[1](true);
  await newer;
  checks[0](true);
  await older;
  assert.deepEqual(f.forwarded, [['c1', 'ready', limit]], 'only the newer ready');
});

test('screen cancellation drops only its own pending ready and cannot replay it', async () => {
  const ice = deferredIce();
  const forwarded = [];
  const origin = {};
  const relay = createRemoteWebrtcRelay({
    subscribed: () => false,
    awaitingFit: () => false,
    screenAuthorized: async (_client, from) => from === origin,
    screenDisplays: async () => [],
    setImages: () => {},
    resolveIceServers: ice.resolveIceServers,
    forward: async (client, signal) => forwarded.push([client, signal.type, signal.viewerAttempt]),
    viewerLeft: async () => {},
    send: async () => {},
  });
  const phone = (client, type, viewerAttempt, from = origin) => {
    const body = type === 'ready' ? { receiveCodecs: ['video/VP8'] } : { reason: 'viewer-left' };
    const signal = relay.accept(client, {
      v: 1,
      source: { kind: 'screen', screenId: '1' },
      type,
      viewerAttempt,
      ...body,
    });
    return relay.forward(client, signal, from);
  };
  const first = phone('c1', 'ready', 1);
  await new Promise((resolve) => setImmediate(resolve));
  await assert.rejects(phone('c1', 'close', 1, {}), /not allowed/);
  await phone('c1', 'close', 1);
  ice.settle(0);
  await first;
  await phone('c1', 'ready', 1);

  const next = phone('c1', 'ready', 2);
  const other = phone('c2', 'ready', 1);
  await new Promise((resolve) => setImmediate(resolve));
  await phone('c1', 'close', 1);
  ice.settle(1);
  ice.settle(2);
  await Promise.all([next, other]);
  assert.deepEqual(forwarded, [
    ['c1', 'close', 1],
    ['c1', 'close', 1],
    ['c1', 'ready', 2],
    ['c2', 'ready', 1],
  ]);
});

test('regression: a screen ready stays bound to the connection that delivered it, across ICE', async () => {
  /** The relay registry: client id → the connection object that holds it. */
  const registry = new Map();
  const forwarded = [];
  const ice = deferredIce();
  const relay = createRemoteWebrtcRelay({
    subscribed: () => true,
    awaitingFit: () => false,
    screenAuthorized: async (clientId, origin) => registry.get(clientId) === origin,
    screenDisplays: async () => [],
    setImages: () => {},
    resolveIceServers: ice.resolveIceServers,
    forward: async (clientId, signal, _servers, origin) => forwarded.push([clientId, signal.type, origin]),
    viewerLeft: async () => {},
    send: async () => {},
  });
  const screenReady = {
    v: REMOTE_WEBRTC_VERSION,
    source: { kind: 'screen', screenId: '1' },
    type: 'ready',
    receiveCodecs: ['video/VP8'],
  };
  const settleSoon = async (index) => {
    await new Promise((resolve) => setImmediate(resolve));
    ice.settle(index);
  };

  // A sends `ready`; A disconnects during ICE (its pending attempt is
  // cancelled); B takes the id. A's `ready` is dropped, never forwarded.
  const a = { name: 'A' };
  registry.set('c1', a);
  const cancelled = relay.forward('c1', relay.accept('c1', screenReady), a);
  await new Promise((resolve) => setImmediate(resolve));
  registry.delete('c1');
  relay.connectionRemoved('c1');
  const b = { name: 'B' };
  registry.set('c1', b);
  await settleSoon(0);
  await cancelled;
  assert.deepEqual(forwarded, []);

  // Without the removal notice the mismatch alone refuses it.
  const a2 = { name: 'A2' };
  registry.set('c1', a2);
  const mismatched = relay.forward('c1', relay.accept('c1', screenReady), a2);
  await new Promise((resolve) => setImmediate(resolve));
  registry.set('c1', b);
  await settleSoon(1);
  await assert.rejects(mismatched, /not allowed/);
  assert.deepEqual(forwarded, []);
  await assert.rejects(relay.screenDisplays('c1', a2), /not allowed/);

  // B's own `ready` is forwarded with B as its origin.
  const own = relay.forward('c1', relay.accept('c1', screenReady), b);
  await settleSoon(2);
  await own;
  assert.deepEqual(forwarded, [['c1', 'ready', b]]);
});

test('relay input is refused from the decoded promote-ack until the matching demote-ack', async () => {
  const f = fixture();
  await f.relay.send('c1', offer);
  assert.equal(f.sent[0][1].event, REMOTE_WEBRTC_SIGNAL_EVENT);
  await f.relay.send('c1', { ...ref, type: 'promote', inputEpoch: 2, geometryGeneration: 1 });
  assert.equal(f.relay.relayInputAllowed('c1', 's1'), true, 'promotion alone moves nothing');
  // A stale ack (wrong epoch) moves nothing either.
  f.relay.accept('c1', { ...ref, type: 'promote-ack', inputEpoch: 1 });
  assert.equal(f.relay.relayInputAllowed('c1', 's1'), true);
  f.relay.accept('c1', { ...ref, type: 'promote-ack', inputEpoch: 2 });
  assert.equal(f.relay.relayInputAllowed('c1', 's1'), false);
  assert.equal(f.relay.relayInputAllowed('c2', 's1'), true, 'per client');
  assert.deepEqual(f.images, [['c1', 's1', false]], 'JPEG images stop for that client only');

  await f.relay.send('c1', { ...ref, type: 'demote', inputEpoch: 3, reason: 'ice-failed' });
  assert.deepEqual(f.images.at(-1), ['c1', 's1', true], 'JPEG comes back at once');
  assert.equal(f.relay.relayInputAllowed('c1', 's1'), false, 'no page input until the phone acks');
  f.relay.accept('c1', { ...ref, type: 'demote-ack', inputEpoch: 2 });
  assert.equal(f.relay.relayInputAllowed('c1', 's1'), false);
  f.relay.accept('c1', { ...ref, type: 'demote-ack', inputEpoch: 3 });
  assert.equal(f.relay.relayInputAllowed('c1', 's1'), true);
});

test('a promote-ack after a demote is stale; close and departure hand input back to the relay', async () => {
  const f = fixture();
  await f.relay.send('c1', offer);
  await f.relay.send('c1', { ...ref, type: 'promote', inputEpoch: 2, geometryGeneration: 1 });
  await f.relay.send('c1', { ...ref, type: 'demote', inputEpoch: 3, reason: 'superseded' });
  f.relay.accept('c1', { ...ref, type: 'promote-ack', inputEpoch: 2 });
  assert.equal(f.relay.relayInputAllowed('c1', 's1'), false, 'still waiting for the demote-ack');
  await f.relay.send('c1', { ...ref, type: 'close', reason: 'superseded' });
  assert.equal(f.relay.relayInputAllowed('c1', 's1'), true);

  await f.relay.send('c1', offer);
  await f.relay.send('c1', { ...ref, type: 'promote', inputEpoch: 2, geometryGeneration: 1 });
  f.relay.accept('c1', { ...ref, type: 'promote-ack', inputEpoch: 2 });
  f.relay.viewerLeft('c1', 's1');
  assert.equal(f.relay.relayInputAllowed('c1', 's1'), true);
  assert.deepEqual(f.images.at(-1), ['c1', 's1', true]);
  assert.deepEqual(f.left, [['c1', 'browser:s1']]);
});

test('a screen source and its display list need the screen grant', async () => {
  const ready = {
    v: REMOTE_WEBRTC_VERSION,
    source: { kind: 'screen', screenId: '1' },
    type: 'ready',
    receiveCodecs: [],
  };
  const denied = fixture({ screen: false });
  const signal = denied.relay.accept('c1', ready);
  await assert.rejects(denied.relay.forward('c1', signal), /not allowed/);
  await assert.rejects(denied.relay.screenDisplays('c1'), /not allowed/);
  assert.deepEqual(denied.forwarded, []);
  const granted = fixture({ screen: true });
  await granted.relay.forward('c1', granted.relay.accept('c1', ready));
  assert.equal(granted.forwarded.length, 1);
  assert.equal((await granted.relay.screenDisplays('c1'))[0].screenId, '1');
});

test('a desktop signal that breaks the contract never reaches the phone', async () => {
  const f = fixture();
  await assert.rejects(f.relay.send('c1', { ...offer, iceTransportPolicy: 'none' }));
  await assert.rejects(
    f.relay.send('c1', {
      ...ref,
      type: 'candidate',
      candidate: { candidate: 'candidate:1 1 udp 1 evil.example.com 1 typ host', sdpMid: '0' },
    })
  );
  assert.deepEqual(f.sent, []);
  // A direct-first offer and a host candidate do pass.
  await f.relay.send('c1', offer);
  await f.relay.send('c1', {
    ...ref,
    type: 'candidate',
    candidate: { candidate: 'candidate:1 1 udp 2122260223 192.168.0.10 50001 typ host', sdpMid: '0' },
  });
  assert.equal(f.sent.length, 2);
});
