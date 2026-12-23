import { createHash, randomBytes, randomUUID } from 'node:crypto';
import { subscribe, unsubscribe } from 'node:diagnostics_channel';
import test, { after } from 'node:test';
import assert from 'node:assert/strict';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs';
import { Agent, Server, request as httpRequest } from 'node:http';
import { createConnection } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

import WebSocket from 'ws';

import {
  admitFrame,
  admitIngress,
  CLAIM_TTL_MS,
  DeviceStore,
  INGRESS_RESERVATION_BYTES,
  MAX_FRAME_BYTES,
  MAX_INFLIGHT_BYTES,
  MAX_INGRESS_BYTES,
  MAX_PENDING_CLAIMS_PER_DEVICE,
  MAX_PHONE_CONNECTIONS_PER_MINUTE,
  MAX_PHONE_CLIENTS_PER_DEVICE,
  MAX_UPLINK_CAPACITY_BYTES,
  MAX_WS_PAYLOAD_BYTES,
  mediaResponseHeaders,
  phoneClientCapacityAvailable,
  RateLimiter,
  readDeviceCredentials,
  registrableDeviceId,
  relayInflightBytes,
  relayIngressStats,
  resetRelayIngressStats,
  routedClientId,
  sendToPhone,
  startRelay,
  UNDECLARED_CAPACITY_BYTES,
  uplinkCapacityFor,
  uplinkCeilings,
} from './server.mjs';
import {
  deviceCookieHeaders,
  encodingAccepted,
  pairingCookieHeaders,
  resolveStaticTarget,
  selectPrecompressed,
  sendStaticFile,
} from './lib/static-http.mjs';
import { decodeRelayBinaryFrame, encodeRelayBinaryFrame } from './lib/relay-binary-frame.mjs';
import {
  DESKTOP_HANDSHAKE_STALLED_CLOSE,
  DESKTOP_HANDSHAKE_STALL_MS,
  DESKTOP_LIVENESS_PROBE_MS,
  DESKTOP_OFFLINE_CLOSE,
} from './lib/relay-legs.mjs';
import { isRoutingId } from './lib/ids.mjs';

// Desktops and hook workers mint UUID device ids; fixtures use real random
// ones so nothing here passes because the value was guessable.
const DEVICE_ID = randomUUID();
const DESKTOP_AUTH = `Basic ${Buffer.from(`${DEVICE_ID}:0123456789abcdef`).toString('base64')}`;

/** A socket stand-in for the forwarding policy: records what was handed over
 *  and only "flushes" when the test says so. */
function fakePhone({ buffered = 0 } = {}) {
  return {
    OPEN: 1,
    readyState: 1,
    bufferedAmount: buffered,
    sent: [],
    closed: null,
    send(data, callback) {
      this.sent.push(data);
      this.bufferedAmount += typeof data === 'string' ? Buffer.byteLength(data) : data.length;
      this.flush = () => {
        this.bufferedAmount = 0;
        callback?.();
      };
    },
    close(code, reason) {
      this.closed = { code, reason };
    },
  };
}

// Every temporary directory a test creates is removed once the file's tests
// have finished, whichever way each test ended.
const tempDirs = [];
const tempDir = (prefix) => {
  const dir = mkdtempSync(prefix);
  tempDirs.push(dir);
  return dir;
};
after(() => {
  for (const dir of tempDirs) rmSync(dir, { recursive: true, force: true });
});

/** Parsed JSON of one received frame, or undefined when it is not JSON. */
const jsonOf = (raw) => {
  try {
    return JSON.parse(String(raw));
  } catch {
    return undefined;
  }
};

/** Polls `ready` until it is truthy; the runner's own limit ends one that never is. */
const eventually = async (ready) => {
  while (!(await ready())) await delay(25);
};

/** Settles once the relay handled everything `ws` sent before: a pong answers in the order of the stream. */
const handled = (ws) =>
  new Promise((resolve) => {
    ws.once('pong', resolve);
    ws.ping();
  });

/** The code `ws` is closed with, or null once the relay answered it after everything it sent before. */
const closedBy = (ws) =>
  Promise.race([new Promise((resolve) => ws.once('close', (code) => resolve(code))), handled(ws).then(() => null)]);

/** Settles once the relay told `phone` that its PC's leg is gone. */
const desktopGone = (phone) =>
  new Promise((resolve) => {
    phone.on('message', (raw) => {
      if (jsonOf(raw)?.resync === 'desktop-gone') resolve();
    });
  });

/** Without Node's own keep-alive timer, only the relay ends an idle connection. */
const disableKeepAliveTimeout = (t) => {
  const { listen } = Server.prototype;
  t.mock.method(Server.prototype, 'listen', function (...args) {
    this.keepAliveTimeout = 0;
    return listen.apply(this, args);
  });
};

/** Tear down every socket a test opened, whatever state it is in. */
const terminateAll = (sockets) => {
  for (const socket of sockets) {
    try {
      socket.terminate();
    } catch {
      /* already closed */
    }
  }
};

test('precompressed siblings are negotiated and never served directly', () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-precompressed-'));
  const assets = join(dir, 'assets');
  mkdirSync(assets);
  const target = join(assets, 'index-AbCdEf123.css');
  writeFileSync(target, `body{color:red}${' '.repeat(2048)}`);
  writeFileSync(`${target}.br`, 'brotli-body-placeholder');
  writeFileSync(`${target}.gz`, 'gzip-body-placeholder');

  const brotli = staticHead(target, 'gzip, deflate, br');
  assert.equal(brotli['Content-Encoding'], 'br');
  assert.equal(brotli['Content-Length'], statSync(`${target}.br`).size);
  assert.equal(brotli.Vary, 'Accept-Encoding');

  const gzipOnly = staticHead(target, 'gzip');
  assert.equal(gzipOnly['Content-Encoding'], 'gzip');
  assert.equal(gzipOnly['Content-Length'], statSync(`${target}.gz`).size);

  const identity = staticHead(target, '');
  assert.equal(identity['Content-Encoding'], undefined);
  assert.equal(identity['Content-Length'], statSync(target).size);

  // A raw build with nothing staged beside it keeps the on-the-fly gzip path,
  // whose length is unknown until the stream ends.
  const plain = join(assets, 'plain-Zz9YyXx87.css');
  writeFileSync(plain, `body{color:blue}${' '.repeat(2048)}`);
  const live = staticHead(plain, 'br, gzip');
  assert.equal(live['Content-Encoding'], 'gzip');
  assert.equal(live['Content-Length'], undefined);

  // The encoded copies answer through negotiation only: fetched directly they
  // would arrive as an undeclared encoding under the wrong content type.
  assert.equal(resolveStaticTarget(dir, '/assets/index-AbCdEf123.css.br').status, 404);
  assert.equal(resolveStaticTarget(dir, '/assets/index-AbCdEf123.css.gz').status, 404);
  assert.equal(resolveStaticTarget(dir, '/assets/index-AbCdEf123.css').status, 200);
});

/** HEAD a file through the real static handler and return its headers. */
function staticHead(target, acceptEncoding) {
  let headers = {};
  sendStaticFile(
    { method: 'HEAD', headers: acceptEncoding ? { 'accept-encoding': acceptEncoding } : {} },
    {
      writeHead(_status, next) {
        headers = next;
      },
      end() {},
      destroy() {},
    },
    target
  );
  return headers;
}

test('encoding negotiation honours q=0 on staged AND live-gzip bodies', () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-negotiation-'));
  const assets = join(dir, 'assets');
  mkdirSync(assets);
  const staged = join(assets, 'index-Q0AbCdEf1.css');
  writeFileSync(staged, `body{color:red}${' '.repeat(2048)}`);
  writeFileSync(`${staged}.gz`, 'gzip-body-placeholder');
  // No sibling beside this one on purpose: with a `.gz` present the refusal is
  // honoured by sibling SELECTION, which says nothing about the live gzip path
  // a raw build (LAN/dev server) actually runs on.
  const live = join(assets, 'live-Q0ZzYyXx9.css');
  writeFileSync(live, `body{color:blue}${' '.repeat(2048)}`);

  // q=0 is a refusal, not a weak preference: a client that says it cannot
  // decode gzip/br must never be handed an encoded body.
  assert.equal(encodingAccepted('gzip;q=0', 'gzip'), false);
  assert.equal(encodingAccepted('gzip;q=0.001', 'gzip'), true);
  assert.equal(encodingAccepted('*;q=0', 'gzip'), false);
  assert.equal(encodingAccepted('*', 'br'), true);

  // Staged sibling path.
  assert.equal(staticHead(staged, 'gzip;q=0')['Content-Encoding'], undefined);
  assert.equal(staticHead(staged, 'br;q=0, gzip;q=0')['Content-Encoding'], undefined);
  assert.equal(staticHead(staged, '*;q=0')['Content-Encoding'], undefined);
  assert.equal(staticHead(staged, 'gzip;q=0.5')['Content-Encoding'], 'gzip');

  // Live compression path: the same refusals, decided where the response body
  // is produced by createGzip instead of read off disk.
  assert.equal(selectPrecompressed(live, 'br, gzip'), null);
  const compressed = staticHead(live, 'gzip');
  assert.equal(compressed['Content-Encoding'], 'gzip');
  // Live gzip has no known length until the stream ends.
  assert.equal(compressed['Content-Length'], undefined);
  const refused = staticHead(live, 'gzip;q=0');
  assert.equal(refused['Content-Encoding'], undefined);
  assert.equal(refused['Content-Length'], statSync(live).size);
  assert.equal(staticHead(live, '*;q=0')['Content-Encoding'], undefined);
  assert.equal(staticHead(live, 'br;q=0, gzip;q=0')['Content-Encoding'], undefined);
  // br is only ever served from a staged sibling, so a br-only client on the
  // live path gets identity rather than a body it cannot decode.
  assert.equal(staticHead(live, 'br')['Content-Encoding'], undefined);
});

test('a symlinked precompressed sibling is never negotiated', (t) => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-negotiation-symlink-'));
  const outside = join(dir, 'outside');
  const assets = join(dir, 'assets');
  mkdirSync(outside);
  mkdirSync(assets);
  const target = join(assets, 'index-Sy0AbCdE1.css');
  writeFileSync(target, `body{color:red}${' '.repeat(2048)}`);
  writeFileSync(`${target}.gz`, 'gzip-body-placeholder');
  writeFileSync(join(outside, 'secret.br'), 'outside');
  try {
    symlinkSync(join(outside, 'secret.br'), `${target}.br`, 'file');
  } catch {
    // Reported as a skip, never a silent pass: the link IS the test, so a host
    // that cannot create one has verified nothing here.
    t.skip('creating a file symlink requires elevation on this host');
    return;
  }
  // A negotiated sibling never passes through resolveStaticTarget, so this
  // check is the only thing between a public asset URL and whatever the link
  // points at.
  assert.equal(selectPrecompressed(target, 'br'), null);
  assert.equal(selectPrecompressed(target, 'br, gzip').encoding, 'gzip');
  const headers = staticHead(target, 'br, gzip');
  assert.equal(headers['Content-Encoding'], 'gzip');
  assert.equal(headers['Content-Length'], statSync(`${target}.gz`).size);
});

test('static responses apply browser security headers without changing HEAD behavior', () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-static-'));
  const target = join(dir, 'index.html');
  writeFileSync(target, '<!doctype html><title>Mixdog</title>');
  let status = 0;
  let headers = {};
  let ended = false;
  sendStaticFile(
    { method: 'HEAD', headers: {} },
    {
      writeHead(nextStatus, nextHeaders) {
        status = nextStatus;
        headers = nextHeaders;
      },
      end() {
        ended = true;
      },
      destroy() {},
    },
    target
  );
  assert.equal(status, 200);
  assert.equal(ended, true);
  assert.equal(headers['X-Content-Type-Options'], 'nosniff');
  assert.equal(headers['X-Frame-Options'], 'DENY');
  assert.equal(headers['Referrer-Policy'], 'no-referrer');
  assert.match(headers['Content-Security-Policy'], /frame-ancestors 'none'/);
  assert.equal(headers['Content-Security-Policy'].match(/script-src[^;]*/)?.[0], "script-src 'self'");
  assert.match(headers['Permissions-Policy'], /camera=\(self\)/);

  const assets = join(dir, 'assets');
  mkdirSync(assets);
  const hashedAsset = join(assets, 'index-AbCdEf123.js');
  writeFileSync(hashedAsset, 'export const ready = true;');
  headers = staticHead(hashedAsset);
  assert.equal(headers['Cache-Control'], 'public, max-age=31536000, immutable');

  const plain = join(dir, 'style.css');
  writeFileSync(plain, 'body{color:red}');
  headers = staticHead(plain);
  assert.equal(headers['Cache-Control'], 'public, max-age=86400');

  // These unhashed bootstrap files are version-locked to the document/worker.
  for (const name of ['boot.js', 'ui-language.js', 'sw-shell.js']) {
    const boot = join(dir, name);
    writeFileSync(boot, 'window.mixdogBoot = true;');
    headers = staticHead(boot);
    assert.equal(headers['Cache-Control'], 'no-cache', name);
  }
});

test('pairing and device cookies keep Max-Age HttpOnly SameSite forms', () => {
  const token = 'abcd';
  assert.equal(
    pairingCookieHeaders(token)['Set-Cookie'],
    `mixdog_token=${token}; Path=/; Max-Age=31536000; HttpOnly; SameSite=Lax`
  );
  assert.equal(
    pairingCookieHeaders(token, { socket: { encrypted: true } })['Set-Cookie'],
    `mixdog_token=${token}; Path=/; Max-Age=31536000; HttpOnly; SameSite=Lax; Secure`
  );
  assert.equal(
    deviceCookieHeaders(DEVICE_ID)['Set-Cookie'],
    `mixdog_device=${DEVICE_ID}; Path=/; Max-Age=31536000; SameSite=Lax`
  );
  assert.equal(
    deviceCookieHeaders(DEVICE_ID, { socket: { encrypted: true } })['Set-Cookie'],
    `mixdog_device=${DEVICE_ID}; Path=/; Max-Age=31536000; SameSite=Lax; Secure`
  );
});

test('inlined renderer boot script receives only its exact CSP hash', () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-inline-boot-'));
  const source = 'window.mixdogBoot = true;';
  const target = join(dir, 'index.html');
  writeFileSync(join(dir, 'boot.js'), source);
  writeFileSync(target, `<!doctype html><script>${source}</script>`);
  const headers = staticHead(target);
  const hash = createHash('sha256').update(source).digest('base64');
  assert.equal(headers['Content-Security-Policy'].match(/script-src[^;]*/)?.[0], `script-src 'self' 'sha256-${hash}'`);
});

test('routing ids share one predicate across store, HTTP, and binary frames', (t) => {
  assert.equal(isRoutingId('12345678-abcd-4321-abcd-1234567890ab'), true);
  assert.equal(isRoutingId(randomUUID()), true);
  assert.equal(isRoutingId(12345678), true);
  assert.equal(isRoutingId('00000001'), true);
  assert.equal(isRoutingId('0000001'), false);
  assert.equal(isRoutingId(''), false);
  assert.equal(isRoutingId(null), false);
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-numeric-id-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const store = new DeviceStore(dir);
  assert.equal(store.authenticate(DEVICE_ID, '0123456789abcdef'), true);
  const registered = store.registerClient(DEVICE_ID, 12345678);
  assert.ok(registered);
  assert.equal(store.clientAccessForToken(registered.token)?.clientId, 12345678);
  const encoded = encodeRelayBinaryFrame({
    clientId: 'not-a-routing-id',
    data: Buffer.from([1]),
  });
  assert.equal(decodeRelayBinaryFrame(encoded), null);
  assert.equal(
    routedClientId(
      Buffer.from(
        JSON.stringify({
          type: 'frame',
          clientId: '12345678-abcd-4321-abcd-1234567890ab',
          data: '',
        })
      )
    ),
    '12345678-abcd-4321-abcd-1234567890ab'
  );
  assert.equal(
    routedClientId(
      Buffer.from(
        JSON.stringify({
          type: 'frame',
          clientId: '00000001',
          data: '',
        })
      )
    ),
    '00000001'
  );
  assert.equal(
    routedClientId(
      Buffer.from(
        JSON.stringify({
          type: 'frame',
          clientId: '0000001',
          data: '',
        })
      )
    ),
    ''
  );
});

test('binary relay envelopes preserve routing metadata without base64', () => {
  const encoded = encodeRelayBinaryFrame({
    clientId: '12345678-abcd-4321-abcd-1234567890ab',
    data: Buffer.from([0, 1, 2, 255]),
    droppable: true,
  });
  const decoded = decodeRelayBinaryFrame(encoded);
  assert.equal(decoded.clientId, '12345678-abcd-4321-abcd-1234567890ab');
  assert.equal(decoded.droppable, true);
  assert.deepEqual([...decoded.data], [0, 1, 2, 255]);
});

test('static target resolution rejects symlink and junction escapes', () => {
  const base = tempDir(join(tmpdir(), 'mixdog-relay-static-path-'));
  const root = join(base, 'renderer');
  const outside = join(base, 'outside');
  mkdirSync(root);
  mkdirSync(outside);
  writeFileSync(join(root, 'index.html'), 'inside');
  writeFileSync(join(outside, 'secret.txt'), 'outside');
  symlinkSync(outside, join(root, 'linked'), process.platform === 'win32' ? 'junction' : 'dir');

  assert.equal(resolveStaticTarget(root, '/index.html').status, 200);
  assert.deepEqual(resolveStaticTarget(root, '/linked/secret.txt'), { status: 403, target: '' });
});

test('device authentication accepts headers and rejects URL credentials', () => {
  const header = `Basic ${Buffer.from('header-device:header-secret').toString('base64')}`;
  assert.deepEqual(
    readDeviceCredentials(
      { headers: { authorization: header } },
      new URL('https://relay.example/desktop?device=query-device&secret=query-secret')
    ),
    { deviceId: 'header-device', secret: 'header-secret' }
  );
  assert.deepEqual(
    readDeviceCredentials(
      { headers: {} },
      new URL('https://relay.example/desktop?device=query-device&secret=query-secret')
    ),
    { deviceId: '', secret: '' }
  );
});

test('device store persists owner-only and refuses corrupt authentication state', () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-store-'));
  const store = new DeviceStore(dir);
  assert.equal(store.authenticate(DEVICE_ID, '0123456789abcdef'), true);
  store.setClientToken(DEVICE_ID, 'fedcba9876543210');
  store.save();
  const path = join(dir, 'devices.json');
  const persisted = JSON.parse(readFileSync(path, 'utf8'));
  assert.match(persisted[DEVICE_ID].secretHash, /^[0-9a-f]{64}$/);
  assert.match(persisted[DEVICE_ID].clientTokenHash, /^[0-9a-f]{64}$/);
  if (process.platform !== 'win32') assert.equal(statSync(path).mode & 0o777, 0o600);
  writeFileSync(path, '{corrupt');
  assert.throws(() => new DeviceStore(dir), /failed to load device store/);
});

test('a new registration is persisted before the credential authenticates', () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-tofu-persist-'));
  const store = new DeviceStore(dir);
  const path = join(dir, 'devices.json');
  const deviceId = randomUUID();
  assert.equal(store.authenticate(deviceId, '0123456789abcdef'), true);
  // Trust-on-first-use mints a credential: it is on disk before it is honored,
  // or the desktop authenticates only until the next relay restart.
  assert.equal(existsSync(path), true);
  assert.ok(JSON.parse(readFileSync(path, 'utf8'))[deviceId]);
  assert.deepEqual([...new DeviceStore(dir).devices.keys()], [deviceId]);

  // A write that cannot land must leave nothing live behind it.
  writeFileSync(join(dir, 'blocked'), 'not a directory');
  store.path = join(dir, 'blocked', 'devices.json');
  const rejected = randomUUID();
  assert.equal(store.authenticate(rejected, '0123456789abcdef'), false);
  assert.equal(store.isKnown(rejected), false);
  // The same holds for a CHANGED pairing token.
  assert.equal(store.setClientToken(deviceId, 'fedcba9876543210'), false);
  assert.equal(store.deviceIdForClientToken('fedcba9876543210'), null);
});

test('client activity updates coalesce into one debounced rewrite', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-touch-debounce-'));
  const store = new DeviceStore(dir);
  const path = join(dir, 'devices.json');
  const deviceId = randomUUID();
  store.authenticate(deviceId, '0123456789abcdef');
  assert.ok(store.registerClient(deviceId, 'bbbbbbbb', {}));
  const before = statSync(path).mtimeMs;
  // lastSeenAt is not a credential: a redial stampede must not turn into one
  // whole-file synchronous rewrite per touch.
  for (let index = 0; index < 500; index += 1) {
    assert.equal(store.touchClient(deviceId, 'bbbbbbbb', {}), true);
  }
  assert.equal(statSync(path).mtimeMs, before);
  assert.ok(store.saveTimer);
  t.mock.timers.tick(400);
  // ...and the debounced beat is what commits them, once.
  assert.equal(store.saveTimer, null);
  assert.ok(JSON.parse(readFileSync(path, 'utf8'))[deviceId].clients.bbbbbbbb.lastSeenAt > 0);
});

test('frame admission bounds every leg without stalling its neighbours', () => {
  const megabyte = 1024 * 1024;
  // An idle leg may always take one frame of any supported size: the budget
  // bounds ACCUMULATION, never the payload a supported client may send.
  assert.equal(admitFrame({ queued: 0, size: MAX_FRAME_BYTES, budget: 8 * megabyte, inflight: 0 }), 'send');
  // A leg that is not draining does not get another one, and the decision is
  // taken BEFORE the enqueue so nothing overshoots by a whole frame.
  assert.equal(admitFrame({ queued: 7 * megabyte, size: 2 * megabyte, budget: 8 * megabyte }), 'slow');
  assert.equal(admitFrame({ queued: 7 * megabyte, size: 2 * megabyte, budget: 8 * megabyte, droppable: true }), 'drop');
  assert.equal(admitFrame({ queued: 0, size: 2 * megabyte, inflight: MAX_INFLIGHT_BYTES }), 'busy');
  assert.equal(admitFrame({ queued: 0, size: 2 * megabyte, inflight: MAX_INFLIGHT_BYTES, droppable: true }), 'drop');

  const congested = fakePhone({ buffered: 8 * megabyte });
  const healthy = fakePhone();
  const frame = 'x'.repeat(2 * megabyte);
  const before = relayInflightBytes();
  // A droppable push to a congested leg is dropped with one resync hint...
  assert.equal(sendToPhone(congested, frame, true), false);
  assert.deepEqual(congested.sent, ['{"resync":1}']);
  assert.equal(congested.closed, null);
  // ...a critical one cuts that leg instead of queueing past its budget...
  assert.equal(sendToPhone(congested, frame, false), false);
  assert.equal(congested.closed.code, 4008);
  // ...and neither outcome touches the sibling leg.
  assert.equal(sendToPhone(healthy, frame, false), true);
  assert.equal(healthy.sent.length, 1);
  assert.equal(healthy.closed, null);
  assert.equal(relayInflightBytes(), before + Buffer.byteLength(frame));
  healthy.flush();
  assert.equal(relayInflightBytes(), before);
});

test('trust-on-first-use refuses to bind a guessable device id', () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-tofu-'));
  const store = new DeviceStore(dir);
  // A short, predictable id could be preclaimed before the real device dials,
  // locking its owner out of a route the attacker now holds the secret for.
  assert.equal(registrableDeviceId('00000001'), false);
  assert.equal(registrableDeviceId(randomUUID()), true);
  assert.equal(store.authenticate('00000001', '0123456789abcdef'), false);
  assert.equal(store.isKnown('00000001'), false);
  const deviceId = randomUUID();
  assert.equal(store.authenticate(deviceId, '0123456789abcdef'), true);
  assert.equal(store.authenticate(deviceId, 'wrong-secret-value'), false);
});

test('a revocation that cannot be persisted is reported as a failure', () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-revoke-persist-'));
  const store = new DeviceStore(dir);
  const deviceId = randomUUID();
  assert.equal(store.authenticate(deviceId, '0123456789abcdef'), true);
  store.setClientToken(deviceId, 'fedcba9876543210');
  store.save();
  // Persistence is the durability boundary for Unpair: a write that cannot
  // land must not be acknowledged, or the credential returns after a restart.
  writeFileSync(join(dir, 'blocked'), 'not a directory');
  store.path = join(dir, 'blocked', 'devices.json');
  assert.equal(store.revoke(deviceId), false);
  assert.equal(store.isKnown(deviceId), true);
  assert.equal(store.deviceIdForClientToken('fedcba9876543210'), deviceId);
});

test('desktop media metadata cannot make the relay origin serve active content', () => {
  const headers = mediaResponseHeaders({
    'content-type': 'image/svg+xml',
    'content-length': 12,
    'set-cookie': 'session=stolen',
    'content-security-policy': 'default-src *',
  });
  assert.equal(headers['Content-Type'], 'application/octet-stream');
  assert.equal(headers['Content-Length'], '12');
  assert.equal(headers['Set-Cookie'], undefined);
  assert.equal(headers['X-Content-Type-Options'], 'nosniff');
  assert.equal(headers['Content-Disposition'], 'attachment');
  assert.equal(headers['Content-Security-Policy'], "default-src 'none'; sandbox");
  const passthrough = mediaResponseHeaders({ 'content-type': 'video/mp4', 'accept-ranges': 'bytes' });
  assert.equal(passthrough['Content-Type'], 'video/mp4');
  assert.equal(passthrough['Accept-Ranges'], 'bytes');
});

test('browser credentials are isolated per desktop and individually revocable', () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-browser-store-'));
  const store = new DeviceStore(dir);
  assert.equal(store.authenticate(DEVICE_ID, '0123456789abcdef'), true);
  store.setClientToken(DEVICE_ID, 'fedcba9876543210');
  const first = store.registerClient(DEVICE_ID, 'bbbbbbbb', {
    name: 'iPhone · Safari',
    platform: 'iPhone',
    browser: 'Safari',
  });
  const second = store.registerClient(DEVICE_ID, 'cccccccc', {
    name: 'Windows · Edge',
    platform: 'Windows',
    browser: 'Edge',
  });
  assert.equal(store.clientAccessForToken(first.token)?.clientId, 'bbbbbbbb');
  assert.equal(store.clientAccessForToken(second.token)?.clientId, 'cccccccc');
  assert.equal(store.listClients(DEVICE_ID, new Set(['bbbbbbbb'])).find((row) => row.id === 'bbbbbbbb')?.online, true);
  assert.equal(store.revokeClient(DEVICE_ID, 'bbbbbbbb'), true);
  assert.equal(store.clientAccessForToken(first.token), null);
  assert.equal(store.clientAccessForToken(second.token)?.deviceId, DEVICE_ID);
  store.save();
  const restored = new DeviceStore(dir);
  assert.deepEqual(
    restored.listClients(DEVICE_ID, new Set()).map((row) => row.id),
    ['cccccccc']
  );
});

test('browser registration exchanges a pairing token for an individual credential', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-browser-http-'));
  const renderer = join(dir, 'renderer');
  mkdirSync(renderer);
  writeFileSync(join(renderer, 'index.html'), '<!doctype html><title>Mixdog</title>');
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data'), rendererDir: renderer });
  try {
    relay.store.authenticate(DEVICE_ID, '0123456789abcdef');
    relay.store.setClientToken(DEVICE_ID, 'fedcba9876543210');
    const origin = `http://127.0.0.1:${relay.port}`;
    const response = await fetch(`${origin}/client/register?token=fedcba9876543210`, {
      method: 'POST',
      headers: { Origin: origin, 'Content-Type': 'application/json' },
      body: JSON.stringify({
        clientId: 'bbbbbbbb',
        name: 'Android · Chrome',
        platform: 'Android',
        browser: 'Chrome',
      }),
    });
    assert.equal(response.status, 200);
    const body = await response.json();
    assert.match(body.token, /^[0-9a-f]{64}$/);
    assert.deepEqual(relay.store.clientAccessForToken(body.token), {
      deviceId: DEVICE_ID,
      clientId: 'bbbbbbbb',
    });
  } finally {
    await relay.close();
  }
});

test('per-device browser capacity preserves normal clients and bounds floods', () => {
  assert.equal(MAX_PHONE_CLIENTS_PER_DEVICE, 32);
  assert.equal(phoneClientCapacityAvailable(0), true);
  assert.equal(phoneClientCapacityAvailable(MAX_PHONE_CLIENTS_PER_DEVICE - 1), true);
  assert.equal(phoneClientCapacityAvailable(MAX_PHONE_CLIENTS_PER_DEVICE), false);
  assert.equal(MAX_PHONE_CONNECTIONS_PER_MINUTE, 120);
  const limiter = new RateLimiter(2, 60_000);
  assert.equal(limiter.allow('device-a'), true);
  assert.equal(limiter.allow('device-a'), true);
  assert.equal(limiter.allow('device-a'), false);
});

test('installability assets bypass the pairing gate; the app shell never does', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-public-assets-'));
  const renderer = join(dir, 'renderer');
  mkdirSync(renderer);
  writeFileSync(join(renderer, 'index.html'), '<!doctype html><title>Mixdog</title>');
  writeFileSync(join(renderer, 'manifest.webmanifest'), '{"name":"Mixdog"}');
  writeFileSync(join(renderer, 'mixdog-192.png'), 'png');
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data'), rendererDir: renderer });
  try {
    const origin = `http://127.0.0.1:${relay.port}`;
    // Browsers fetch the manifest and its icons without cookies; a 401 there
    // silently breaks "install app" into an icon-less shortcut.
    assert.equal((await fetch(`${origin}/manifest.webmanifest`)).status, 200);
    assert.equal((await fetch(`${origin}/mixdog-192.png`)).status, 200);
    assert.equal((await fetch(`${origin}/`)).status, 401);
    assert.equal((await fetch(`${origin}/index.html`)).status, 401);
  } finally {
    await relay.close();
  }
});

test('a malformed media path answers 400 and leaves the relay serving', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-bad-encoding-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data') });
  try {
    const origin = `http://127.0.0.1:${relay.port}`;
    // Percent-decoding throws on this input, and the request is
    // unauthenticated: it must become a response, never a crash loop for the
    // whole fleet.
    assert.equal((await fetch(`${origin}/media/%`)).status, 400);
    assert.equal((await fetch(`${origin}/media/%ZZ`)).status, 400);
    assert.equal((await fetch(`${origin}/healthz`)).status, 200);
  } finally {
    await relay.close();
  }
});

test('an unknown query token is never persisted as the pairing cookie', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-fixation-'));
  const renderer = join(dir, 'renderer');
  mkdirSync(renderer);
  writeFileSync(join(renderer, 'index.html'), '<!doctype html><title>Mixdog</title>');
  writeFileSync(join(renderer, 'manifest.webmanifest'), '{"name":"Mixdog"}');
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data'), rendererDir: renderer });
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const registered = relay.store.registerClient(deviceId, 'bbbbbbbb', {});
    const origin = `http://127.0.0.1:${relay.port}`;
    // A public asset link carrying someone else's token would otherwise plant
    // an HttpOnly session cookie the visitor can neither see nor clear.
    const planted = await fetch(`${origin}/manifest.webmanifest?token=${'f'.repeat(64)}`);
    assert.equal(planted.status, 200);
    assert.equal(String(planted.headers.get('set-cookie') || '').includes('mixdog_token'), false);
    const paired = await fetch(`${origin}/manifest.webmanifest?token=${registered.token}`);
    assert.match(String(paired.headers.get('set-cookie')), /mixdog_token=/);
  } finally {
    await relay.close();
  }
});

test('close ends a connection that is mid-request instead of waiting for its client', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-close-busy-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data') });
  const socket = createConnection(relay.port, '127.0.0.1');
  socket.on('error', () => {});
  try {
    // One write: the answer to the first request proves the relay has read the
    // unfinished second one with it, so the connection is not idle.
    socket.write('GET /healthz HTTP/1.1\r\nHost: relay\r\n\r\nGET /healthz HTTP/1.1\r\nHost: relay\r\n');
    await new Promise((resolveData) => socket.once('data', resolveData));
    // Left open, the connection outlives the 5 s keep-alive window before close() resolves.
    const bound = new AbortController();
    const outcome = await Promise.race([
      relay.close().then(() => 'closed'),
      delay(2_500, 'waiting', { signal: bound.signal }),
    ]);
    bound.abort();
    assert.equal(outcome, 'closed');
  } finally {
    socket.destroy();
    await relay.close();
  }
});

test('close lets an in-flight static download finish before closing its keep-alive socket', async (t) => {
  disableKeepAliveTimeout(t);
  const agent = new Agent({ keepAlive: true });
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-close-inflight-'));
  const renderer = join(dir, 'renderer');
  mkdirSync(join(renderer, 'assets'), { recursive: true });
  writeFileSync(join(renderer, 'index.html'), '<!doctype html><title>Mixdog</title>');
  // Larger than loopback TCP buffers so createReadStream stays in flight while the reader is paused.
  const payload = randomBytes(4 * 1024 * 1024);
  writeFileSync(join(renderer, 'assets', 'bundle.js'), payload);
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data'), rendererDir: renderer });
  let req = null;
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const registered = relay.store.registerClient(deviceId, 'bbbbbbbb', {});
    const chunks = [];
    const { response, finished } = await new Promise((resolveStart, rejectStart) => {
      req = httpRequest({
        host: '127.0.0.1',
        port: relay.port,
        path: `/assets/bundle.js?token=${registered.token}`,
        agent,
        headers: { connection: 'keep-alive', 'accept-encoding': 'identity' },
      });
      req.once('error', rejectStart);
      req.once('response', (res) => {
        req.removeListener('error', rejectStart);
        const done = new Promise((resolveEnd, rejectEnd) => {
          req.once('error', rejectEnd);
          res.once('error', rejectEnd);
          res.once('aborted', () => rejectEnd(new Error('response aborted')));
          res.once('close', () => {
            if (!res.complete) rejectEnd(new Error('response closed incomplete'));
          });
          res.once('end', resolveEnd);
        });
        res.on('data', (chunk) => {
          chunks.push(chunk);
          if (chunks.length === 1) {
            res.pause();
            resolveStart({ response: res, finished: done });
          }
        });
      });
      req.end();
    });
    assert.equal(response.statusCode, 200);
    assert.ok(chunks[0].length < payload.length);

    let closed = false;
    const closePromise = relay.close().then(() => {
      closed = true;
    });
    // A refused new connection proves server.close() and its idle sweep already ran.
    await eventually(
      () =>
        new Promise((resolveProbe) => {
          const probe = createConnection(relay.port, '127.0.0.1');
          probe.once('connect', () => {
            probe.destroy();
            resolveProbe(false);
          });
          probe.once('error', () => resolveProbe(true));
        })
    );
    assert.equal(closed, false);

    response.resume();
    await finished;
    assert.equal(Buffer.compare(Buffer.concat(chunks), payload), 0);

    await closePromise;
  } finally {
    req?.destroy();
    agent.destroy();
    await relay.close();
  }
});

test('close lets an in-flight pairing registration body finish and answer', async (t) => {
  disableKeepAliveTimeout(t);
  const agent = new Agent({ keepAlive: true });
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-close-pairing-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data') });
  let req = null;
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    relay.store.setClientToken(deviceId, 'fedcba9876543210');
    const body = JSON.stringify({ clientId: 'cccccccc', name: 'Phone' });
    req = httpRequest({
      host: '127.0.0.1',
      port: relay.port,
      method: 'POST',
      path: '/client/register?token=fedcba9876543210',
      agent,
      headers: {
        origin: `http://127.0.0.1:${relay.port}`,
        connection: 'keep-alive',
        expect: '100-continue',
        'content-type': 'application/json',
        'content-length': Buffer.byteLength(body),
      },
    });
    const responsePromise = new Promise((resolveResponse, rejectResponse) => {
      req.once('error', rejectResponse);
      req.once('response', (res) => {
        const chunks = [];
        res.on('data', (chunk) => chunks.push(chunk));
        res.once('error', rejectResponse);
        res.once('aborted', () => rejectResponse(new Error('response aborted')));
        res.once('end', () =>
          resolveResponse({
            statusCode: res.statusCode,
            headers: res.headers,
            text: Buffer.concat(chunks).toString('utf8'),
          })
        );
      });
    });
    // 100 Continue proves the relay dispatched the request and is reading its body.
    await new Promise((resolveContinue, rejectContinue) => {
      req.once('continue', resolveContinue);
      req.once('error', rejectContinue);
    });

    let closed = false;
    const closePromise = relay.close().then(() => {
      closed = true;
    });
    await eventually(
      () =>
        new Promise((resolveProbe) => {
          const probe = createConnection(relay.port, '127.0.0.1');
          probe.once('connect', () => {
            probe.destroy();
            resolveProbe(false);
          });
          probe.once('error', () => resolveProbe(true));
        })
    );
    assert.equal(closed, false);

    req.end(body);
    const reply = await responsePromise;
    assert.equal(reply.statusCode, 200);
    assert.equal(reply.headers.connection, 'keep-alive');
    const parsed = JSON.parse(reply.text);
    assert.equal(typeof parsed.token, 'string');
    assert.equal(relay.store.deviceIdForClientToken(parsed.token), deviceId);

    await closePromise;
  } finally {
    req?.destroy();
    agent.destroy();
    await relay.close();
  }
});

test('close lets two pipelined owed responses on one connection both finish', async (t) => {
  disableKeepAliveTimeout(t);
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-close-pipelined-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data') });
  const socket = createConnection(relay.port, '127.0.0.1');
  let socketError = null;
  socket.on('error', (error) => {
    socketError = error;
  });
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    relay.store.setClientToken(deviceId, 'fedcba9876543210');
    const body = JSON.stringify({ clientId: 'cccccccc', name: 'Phone' });
    const chunks = [];
    const gotContinue = new Promise((resolveContinue) => {
      const onData = (chunk) => {
        chunks.push(chunk);
        if (Buffer.concat(chunks).includes('100 Continue')) {
          socket.off('data', onData);
          resolveContinue();
        }
      };
      socket.on('data', onData);
    });
    socket.write(
      'POST /client/register?token=fedcba9876543210 HTTP/1.1\r\n' +
        `Host: 127.0.0.1:${relay.port}\r\n` +
        `Origin: http://127.0.0.1:${relay.port}\r\n` +
        'Expect: 100-continue\r\n' +
        'Content-Type: application/json\r\n' +
        `Content-Length: ${Buffer.byteLength(body)}\r\n\r\n`
    );
    await gotContinue;

    let closed = false;
    const closePromise = relay.close().then(() => {
      closed = true;
    });
    await eventually(
      () =>
        new Promise((resolveProbe) => {
          const probe = createConnection(relay.port, '127.0.0.1');
          probe.once('connect', () => {
            probe.destroy();
            resolveProbe(false);
          });
          probe.once('error', () => resolveProbe(true));
        })
    );
    assert.equal(closed, false);

    const ended = new Promise((resolveEnd) => {
      socket.on('data', (chunk) => chunks.push(chunk));
      socket.once('end', resolveEnd);
    });
    // Send the first request's body together with a second complete request so
    // Node queues both owed responses on this socket before the first finishes.
    socket.write(`${body}GET /healthz HTTP/1.1\r\nHost: 127.0.0.1:${relay.port}\r\n\r\n`);
    await ended;

    await closePromise;
    assert.equal(socketError, null);

    const wire = Buffer.concat(chunks).toString('utf8');
    const responses = wire.split('HTTP/1.1 200 OK\r\n').slice(1);
    assert.equal(responses.length, 2);
    assert.match(responses[0], /\r\nConnection: keep-alive\r\n/i);
    assert.match(responses[1], /\r\nConnection: keep-alive\r\n/i);
    const tokenMatch = responses[0].match(/"token":"([0-9a-f]+)"/);
    assert.ok(tokenMatch);
    assert.equal(relay.store.deviceIdForClientToken(tokenMatch[1]), deviceId);
    assert.ok(responses[1].includes('{"status":"ok"}'));
  } finally {
    socket.destroy();
    await relay.close();
  }
});

test('the device route opens the shell and aims its manifest back at that route', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-device-route-'));
  const renderer = join(dir, 'renderer');
  mkdirSync(renderer);
  writeFileSync(join(renderer, 'index.html'), '<!doctype html><title>Mixdog</title>');
  writeFileSync(
    join(renderer, 'manifest.webmanifest'),
    JSON.stringify({
      id: '/',
      name: 'Mixdog',
      start_url: '/',
      scope: '/',
      share_target: { action: '/share-target', method: 'POST' },
    })
  );
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data'), rendererDir: renderer });
  try {
    relay.store.authenticate(DEVICE_ID, '0123456789abcdef');
    const origin = `http://127.0.0.1:${relay.port}`;
    // A route naming a desktop this relay never registered reveals nothing.
    assert.equal((await fetch(`${origin}/d/cccccccc/`)).status, 401);
    // Nor does the bare app shell: it is for approved browsers only.
    assert.equal((await fetch(`${origin}/`)).status, 401);
    const shell = await fetch(`${origin}/d/${DEVICE_ID}/`);
    assert.equal(shell.status, 200);
    // The cookie carries the route across the root asset requests that follow.
    assert.match(String(shell.headers.get('set-cookie')), new RegExp(`mixdog_device=${DEVICE_ID}`));
    const manifest = await (await fetch(`${origin}/d/${DEVICE_ID}/manifest.webmanifest`)).json();
    // An install captures start_url, so it is what tells the installed app
    // which desktop to ask for approval.
    assert.equal(manifest.start_url, `/d/${DEVICE_ID}/`);
    assert.equal(manifest.scope, `/d/${DEVICE_ID}/`);
    assert.equal(manifest.id, `/d/${DEVICE_ID}/`);
    // An installer drops a share_target action that falls outside the scope,
    // and with it the share sheet entry a phone screenshot arrives through.
    assert.equal(manifest.share_target.action, `/d/${DEVICE_ID}/share-target`);
  } finally {
    await relay.close();
  }
});

test('a share POST that outran the service worker reopens the app instead of failing', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-share-target-'));
  const renderer = join(dir, 'renderer');
  mkdirSync(renderer);
  writeFileSync(join(renderer, 'index.html'), '<!doctype html><title>Mixdog</title>');
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data'), rendererDir: renderer });
  try {
    const origin = `http://127.0.0.1:${relay.port}`;
    // The worker normally answers this POST on the device; the relay never
    // stores the payload, so the share is reopened rather than 405'd.
    const shared = await fetch(`${origin}/d/${DEVICE_ID}/share-target`, {
      method: 'POST',
      body: 'ignored',
      redirect: 'manual',
    });
    assert.equal(shared.status, 303);
    assert.equal(shared.headers.get('location'), `/d/${DEVICE_ID}/`);
    // Every other write to the static surface still refuses.
    assert.equal((await fetch(`${origin}/index.html`, { method: 'POST', body: 'x' })).status, 405);
  } finally {
    await relay.close();
  }
});

test('an approval mints the credential; the relay only routes the request', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-claim-'));
  const renderer = join(dir, 'renderer');
  mkdirSync(renderer);
  writeFileSync(join(renderer, 'index.html'), '<!doctype html><title>Mixdog</title>');
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data'), rendererDir: renderer });
  const origin = `http://127.0.0.1:${relay.port}`;
  const publicKey = 'k'.repeat(87);
  let desktop = null;
  try {
    relay.store.authenticate(DEVICE_ID, '0123456789abcdef');
    desktop = new WebSocket(`ws://127.0.0.1:${relay.port}/desktop`, {
      headers: { Authorization: DESKTOP_AUTH },
    });
    await new Promise((opened, failed) => {
      desktop.once('open', opened);
      desktop.once('error', failed);
    });
    const forwarded = new Promise((received) => {
      desktop.on('message', (raw) => {
        const value = jsonOf(raw);
        if (value === undefined) return;
        if (value.type === 'client-claim') received(value);
      });
    });
    const started = await fetch(`${origin}/claim`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', Origin: origin },
      body: JSON.stringify({
        deviceId: DEVICE_ID,
        clientId: 'bbbbbbbb',
        publicKey,
        name: 'iPhone · Web app',
      }),
    });
    assert.equal(started.status, 202);
    const { claimId } = await started.json();
    const request = await forwarded;
    assert.equal(request.claimId, claimId);
    assert.equal(request.clientId, 'bbbbbbbb');
    assert.equal(request.publicKey, publicKey);
    assert.ok(request.expiresAt > Date.now());
    assert.ok(request.expiresAt <= Date.now() + CLAIM_TTL_MS);
    // Pending means pending: no credential exists before the desktop answers.
    assert.equal((await (await fetch(`${origin}/claim/${claimId}`)).json()).status, 'pending');
    desktop.send(JSON.stringify({ type: 'claim-approve', claimId, sealed: { box: 'opaque' } }));
    let answer = { status: 'pending' };
    await eventually(async () => {
      answer = await (await fetch(`${origin}/claim/${claimId}`)).json();
      return answer.status !== 'pending';
    });
    assert.equal(answer.status, 'approved');
    assert.match(answer.token, /^[0-9a-f]{64}$/);
    // The relay forwards the sealed material without a key to open it.
    assert.deepEqual(answer.sealed, { box: 'opaque' });
    assert.equal(relay.store.deviceIdForClientToken(answer.token), DEVICE_ID);
    // A lost answer can be asked for again, and only by the claim id.
    const again = await (await fetch(`${origin}/claim/${claimId}`)).json();
    assert.equal(again.status, 'approved');
    assert.equal(again.token, answer.token);
    // An id this relay never held (a restart) is unknown, not expired.
    assert.equal((await (await fetch(`${origin}/claim/${randomUUID()}`)).json()).status, 'unknown');
  } finally {
    try {
      desktop?.close();
    } catch {
      /* already closed */
    }
    await relay.close();
  }
});

test('a reopened request resumes instead of prompting the desktop again', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-claim-resume-'));
  const renderer = join(dir, 'renderer');
  mkdirSync(renderer);
  writeFileSync(join(renderer, 'index.html'), '<!doctype html><title>Mixdog</title>');
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data'), rendererDir: renderer });
  const origin = `http://127.0.0.1:${relay.port}`;
  let desktop = null;
  try {
    relay.store.authenticate(DEVICE_ID, '0123456789abcdef');
    desktop = new WebSocket(`ws://127.0.0.1:${relay.port}/desktop`, {
      headers: { Authorization: DESKTOP_AUTH },
    });
    await new Promise((opened, failed) => {
      desktop.once('open', opened);
      desktop.once('error', failed);
    });
    let prompts = 0;
    desktop.on('message', (raw) => {
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.type === 'client-claim') prompts += 1;
    });
    const claim = (publicKey) =>
      fetch(`${origin}/claim`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json', Origin: origin },
        body: JSON.stringify({ deviceId: DEVICE_ID, clientId: 'bbbbbbbb', publicKey }),
      }).then((response) => response.json());
    // A phone that reloads mid-approval re-sends the same request; the user is
    // already looking at that prompt, so it must not raise another.
    const first = await claim('k'.repeat(87));
    const again = await claim('k'.repeat(87));
    assert.equal(again.claimId, first.claimId);
    // A different container is a different request and does get its own.
    const other = await claim('m'.repeat(87));
    assert.notEqual(other.claimId, first.claimId);
    await eventually(() => prompts >= 2);
    await delay(120);
    assert.equal(prompts, 2);
  } finally {
    try {
      desktop?.close();
    } catch {
      /* already closed */
    }
    await relay.close();
  }
});

test('a claim for an unknown desktop is refused and never reaches a leg', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-claim-unknown-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data') });
  const origin = `http://127.0.0.1:${relay.port}`;
  try {
    const refused = await fetch(`${origin}/claim`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', Origin: origin },
      body: JSON.stringify({
        deviceId: 'dddddddd',
        clientId: 'bbbbbbbb',
        publicKey: 'k'.repeat(87),
      }),
    });
    assert.equal(refused.status, 404);
    // Cross-origin callers cannot open a claim at all.
    const crossOrigin = await fetch(`${origin}/claim`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', Origin: 'http://evil.example' },
      body: JSON.stringify({
        deviceId: 'dddddddd',
        clientId: 'bbbbbbbb',
        publicKey: 'k'.repeat(87),
      }),
    });
    assert.equal(crossOrigin.status, 403);
  } finally {
    await relay.close();
  }
});

test('phone /ws accepts only per-browser credentials; others close 4005', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-ws-4005-'));
  const renderer = join(dir, 'renderer');
  mkdirSync(renderer);
  writeFileSync(join(renderer, 'index.html'), '<!doctype html><title>Mixdog</title>');
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data'), rendererDir: renderer });
  try {
    relay.store.authenticate(DEVICE_ID, '0123456789abcdef');
    relay.store.setClientToken(DEVICE_ID, 'fedcba9876543210');
    const origin = `http://127.0.0.1:${relay.port}`;
    const closeOf = (tokenValue) =>
      new Promise((resolveClose, rejectClose) => {
        const ws = new WebSocket(`ws://127.0.0.1:${relay.port}/ws?token=${tokenValue}`, {
          headers: { Origin: origin },
        });
        ws.on('close', (code) => resolveClose(code));
        ws.on('error', rejectClose);
      });
    // Legacy shared bootstrap tokens and unknown tokens are not retryable:
    // the phone must drop its pairing and rescan.
    assert.equal(await closeOf('fedcba9876543210'), 4005);
    assert.equal(await closeOf('0123456789abcdef0123456789abcdef'), 4005);
    // A real per-browser credential WITHOUT `&hold=1` gets the retryable
    // "PC offline" code (4002) immediately, never 4005 and never parked.
    const registered = relay.store.registerClient(DEVICE_ID, 'bbbbbbbb', {});
    assert.equal(await closeOf(registered.token), DESKTOP_OFFLINE_CLOSE);
  } finally {
    await relay.close();
  }
});

test('phone dialing while PC is offline: without hold=1 closes 4002 at once; with hold=1 parks and connects on PC return', async (t) => {
  const GRACE_MS = 5_000;
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-offline-park-'));
  const renderer = join(dir, 'renderer');
  mkdirSync(renderer);
  writeFileSync(join(renderer, 'index.html'), '<!doctype html><title>Mixdog</title>');
  const relay = await startRelay({
    port: 0,
    dataDir: join(dir, 'data'),
    rendererDir: renderer,
    offlineGraceMs: GRACE_MS,
  });
  // The offline grace runs on the test's clock, which only the tick below moves.
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const sockets = [];
  const nextClientOpen = (ws) =>
    new Promise((resolve) => {
      const onMessage = (raw) => {
        const value = jsonOf(raw);
        if (value?.type !== 'client-open') return;
        ws.off('message', onMessage);
        resolve(value);
      };
      ws.on('message', onMessage);
    });
  try {
    relay.store.authenticate(DEVICE_ID, '0123456789abcdef');
    const registered = relay.store.registerClient(DEVICE_ID, 'bbbbbbbb', {});
    // Older phone build without `&hold=1`: closed 4002 immediately without waiting for the offline grace.
    const legacy = await new Promise((resolve, reject) => {
      const messages = [];
      const ws = new WebSocket(`ws://127.0.0.1:${relay.port}/ws?token=${registered.token}`, {
        headers: { Origin: `http://127.0.0.1:${relay.port}` },
      });
      sockets.push(ws);
      ws.on('message', (raw) => messages.push(raw.toString()));
      ws.once('close', (code, reason) => resolve({ code, reason: reason.toString(), messages }));
      ws.once('error', reject);
    });
    assert.deepEqual(legacy, { code: DESKTOP_OFFLINE_CLOSE, reason: 'desktop offline', messages: [] });

    // New phone with `&hold=1` during cold offline (covers relay restart): held and told desktop-gone at once.
    const phoneMessages = [];
    let onPhoneMessage = null;
    const nextPhoneMessage = () =>
      phoneMessages.length > 0
        ? Promise.resolve(phoneMessages.shift())
        : new Promise((resolve) => {
            onPhoneMessage = resolve;
          });
    const phone = new WebSocket(`ws://127.0.0.1:${relay.port}/ws?token=${registered.token}&hold=1`, {
      headers: { Origin: `http://127.0.0.1:${relay.port}` },
    });
    sockets.push(phone);
    phone.on('message', (raw) => {
      const text = raw.toString();
      if (onPhoneMessage) {
        const resolve = onPhoneMessage;
        onPhoneMessage = null;
        resolve(text);
      } else {
        phoneMessages.push(text);
      }
    });
    await new Promise((resolve, reject) => {
      phone.once('open', resolve);
      phone.once('error', reject);
    });
    let phoneClosed = false;
    phone.once('close', () => {
      phoneClosed = true;
    });
    // Relay tells the phone at once that its PC is offline while parking it.
    assert.equal(await nextPhoneMessage(), '{"resync":"desktop-gone"}');
    // Liveness ping works while parked.
    phone.send('{"ping":1}');
    assert.equal(await nextPhoneMessage(), '{"pong":1}');
    t.mock.timers.tick(GRACE_MS - 1);
    assert.equal(await closedBy(phone), null);

    // PC connects within offline grace and is immediately told about the parked phone.
    const desktop = new WebSocket(`ws://127.0.0.1:${relay.port}/desktop`, {
      headers: { Authorization: DESKTOP_AUTH },
    });
    sockets.push(desktop);
    const opened = nextClientOpen(desktop);
    await new Promise((resolve, reject) => {
      desktop.once('open', resolve);
      desktop.once('error', reject);
    });
    const envelope = await opened;
    assert.equal(envelope.browserClientId, 'bbbbbbbb');
    assert.equal(phoneClosed, false);
  } finally {
    t.mock.timers.reset();
    terminateAll(sockets);
    await relay.close();
  }
});

test('phone websocket survives a desktop leg redial and is re-announced', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-desktop-redial-'));
  const renderer = join(dir, 'renderer');
  mkdirSync(renderer);
  writeFileSync(join(renderer, 'index.html'), '<!doctype html><title>Mixdog</title>');
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data'), rendererDir: renderer });
  const sockets = [];
  const openSocket = (url, options) =>
    new Promise((resolve, reject) => {
      const ws = new WebSocket(url, options);
      sockets.push(ws);
      ws.once('open', () => resolve(ws));
      ws.once('error', reject);
    });
  const nextClientOpen = (ws) =>
    new Promise((resolve) => {
      const onMessage = (raw) => {
        const value = jsonOf(raw);
        if (value === undefined) return;
        if (value.type !== 'client-open') return;
        ws.off('message', onMessage);
        resolve(value.clientId);
      };
      ws.on('message', onMessage);
    });
  try {
    relay.store.authenticate(DEVICE_ID, '0123456789abcdef');
    const registered = relay.store.registerClient(DEVICE_ID, 'bbbbbbbb', {});
    const desktopUrl = `ws://127.0.0.1:${relay.port}/desktop`;
    const desktopOptions = { headers: { Authorization: DESKTOP_AUTH } };
    const firstDesktop = await openSocket(desktopUrl, desktopOptions);
    const firstOpen = nextClientOpen(firstDesktop);
    const phone = await openSocket(`ws://127.0.0.1:${relay.port}/ws?token=${registered.token}`, {
      headers: { Origin: `http://127.0.0.1:${relay.port}` },
    });
    const relayClientId = await firstOpen;
    let phoneClosed = false;
    phone.once('close', () => {
      phoneClosed = true;
    });

    firstDesktop.close();
    await delay(100);
    assert.equal(phoneClosed, false);

    const secondDesktop = new WebSocket(desktopUrl, desktopOptions);
    sockets.push(secondDesktop);
    const secondOpen = nextClientOpen(secondDesktop);
    await new Promise((resolve, reject) => {
      secondDesktop.once('open', resolve);
      secondDesktop.once('error', reject);
    });
    assert.equal(await secondOpen, relayClientId);
    await delay(100);
    assert.equal(phoneClosed, false);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('a desktop leg that misses a joining phone handshake turn is closed so the PC redials', async (t) => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-handshake-stall-'));
  const renderer = join(dir, 'renderer');
  mkdirSync(renderer);
  writeFileSync(join(renderer, 'index.html'), '<!doctype html><title>Mixdog</title>');
  const STALL_MS = 150;
  const PROBE_MS = 100;
  const relay = await startRelay({
    port: 0,
    dataDir: join(dir, 'data'),
    rendererDir: renderer,
    handshakeStallMs: STALL_MS,
    livenessProbeMs: PROBE_MS,
  });
  // The relay's clock is the test's: how long the real sockets take costs no leg its turn.
  t.mock.timers.enable({ apis: ['setTimeout'] });
  let clock = 1_000;
  t.mock.method(performance, 'now', () => (clock += 0.001));
  const probes = { sent: 0, answered: 0 };
  let cuts = 0;
  const { ping, close, emit } = WebSocket.prototype;
  t.mock.method(WebSocket.prototype, 'close', function (code, ...args) {
    if (code === DESKTOP_HANDSHAKE_STALLED_CLOSE) cuts += 1;
    return close.call(this, code, ...args);
  });
  t.mock.method(WebSocket.prototype, 'ping', function (...args) {
    probes.sent += 1;
    return ping.apply(this, args);
  });
  t.mock.method(WebSocket.prototype, 'emit', function (event, ...args) {
    const heard = emit.call(this, event, ...args);
    if (event === 'pong') probes.answered += 1;
    return heard;
  });
  const nextTurn = () => new Promise((resolve) => setImmediate(resolve));
  const STEP_MS = 5;
  /** Moves the relay's clock on; a leg that `answers` has its probe answered before the clock moves again. */
  const pass = async (ms, answers) => {
    for (let passed = 0; passed < ms; passed += STEP_MS) {
      clock += STEP_MS;
      t.mock.timers.tick(STEP_MS);
      while (answers && probes.answered < probes.sent) await nextTurn();
    }
  };
  const sockets = [];
  const open = async (url, options) => {
    const ws = await openWebSocket(url, options);
    sockets.push(ws);
    return ws;
  };
  const closeCode = (ws) => new Promise((resolveClose) => ws.once('close', (code) => resolveClose(code)));
  /** `ws` owes a turn from now on and stays silent: probed the moment the turn runs out, cut the moment the probe does. */
  const cutForSilence = async (ws) => {
    const closed = closeCode(ws);
    const before = { probes: probes.sent, cuts };
    await pass(STALL_MS - STEP_MS, false);
    assert.equal(probes.sent, before.probes, 'the leg keeps its whole turn');
    await pass(STEP_MS, false);
    assert.equal(probes.sent, before.probes + 1, 'the missed turn is probed');
    await pass(PROBE_MS - STEP_MS, false);
    assert.equal(cuts, before.cuts, 'the leg keeps its whole probe');
    await pass(STEP_MS, false);
    assert.equal(cuts, before.cuts + 1, 'the unanswered probe closes the leg');
    assert.equal(await closed, DESKTOP_HANDSHAKE_STALLED_CLOSE);
  };
  const heard = (ws, text) =>
    new Promise((resolveHeard) => {
      const onMessage = (raw) => {
        if (!String(raw).includes(text)) return;
        ws.off('message', onMessage);
        resolveHeard();
      };
      ws.on('message', onMessage);
    });
  const clientOpen = (ws) =>
    new Promise((resolveOpen) => {
      const onMessage = (raw) => {
        const value = jsonOf(raw);
        if (value?.type !== 'client-open') return;
        ws.off('message', onMessage);
        resolveOpen(value.clientId);
      };
      ws.on('message', onMessage);
    });
  try {
    relay.store.authenticate(DEVICE_ID, '0123456789abcdef');
    const registered = relay.store.registerClient(DEVICE_ID, 'bbbbbbbb', {});
    const desktopUrl = `ws://127.0.0.1:${relay.port}/desktop`;
    const desktopOptions = { headers: { Authorization: DESKTOP_AUTH } };
    const phoneUrl = `ws://127.0.0.1:${relay.port}/ws?token=${registered.token}`;
    const phoneOptions = { headers: { Origin: `http://127.0.0.1:${relay.port}` } };

    // A desktop that answers both of its turns keeps its leg.
    const healthy = await open(desktopUrl, desktopOptions);
    const firstOpen = clientOpen(healthy);
    const phone = await open(phoneUrl, phoneOptions);
    const clientId = await firstOpen;
    const phoneHeard = new Promise((resolveHeard) => phone.once('message', resolveHeard));
    healthy.send(JSON.stringify({ type: 'frame', clientId, data: '{"challenge":"c"}' }));
    await phoneHeard;
    const helloArrived = new Promise((resolveHello) =>
      healthy.on('message', (raw) => {
        if (jsonOf(raw)?.type === 'frame') resolveHello();
      })
    );
    phone.send('{"hello":1}');
    await helloArrived;
    const readyArrived = heard(phone, '"ready":1');
    healthy.send(JSON.stringify({ type: 'frame', clientId, data: '{"ready":1}' }));
    await readyArrived;
    await pass(STALL_MS * 3, true);
    assert.equal(await closedBy(healthy), null, 'an answered handshake leaves the leg alone');

    let phoneClosed = false;
    phone.once('close', () => {
      phoneClosed = true;
    });
    // A replacement leg that is slow with this phone's challenge but still
    // answers pings is a live PC: one late handshake never costs its leg.
    const slow = await open(desktopUrl, desktopOptions);
    const probed = probes.sent;
    await pass(STALL_MS + PROBE_MS + 150, true);
    assert.ok(probes.sent > probed, 'the slow leg was probed');
    assert.equal(await closedBy(slow), null, 'a slow-but-live PC keeps its shared leg');

    // A leg that neither takes its turn nor answers the probe is dead: the
    // relay closes the leg, never the phone. (autoPong off: a peer that has
    // stopped reading.)
    const deadOptions = { ...desktopOptions, autoPong: false };
    await cutForSilence(await open(desktopUrl, deadOptions));

    // A leg that sends the challenge but never answers the hello is cut too,
    // and the clock for that answer starts at the hello.
    const halfway = await open(desktopUrl, deadOptions);
    const challenged = heard(phone, '"challenge":"d"');
    halfway.send(JSON.stringify({ type: 'frame', clientId, data: '{"challenge":"d"}' }));
    await challenged;
    await pass(STALL_MS / 3, false);
    const helloCarried = heard(halfway, 'hello');
    phone.send('{"hello":2}');
    await helloCarried;
    await cutForSilence(halfway);
    assert.equal(phoneClosed, false);
    assert.equal(await closedBy(phone), null, 'the waiting phone keeps its socket through the redial');
  } finally {
    t.mock.timers.reset();
    terminateAll(sockets);
    await relay.close();
  }
});

test('the PC-offline close is its own code and never a pairing-revoking one', () => {
  assert.equal(DESKTOP_OFFLINE_CLOSE, 4002);
  assert.ok(![4003, 4004, 4005].includes(DESKTOP_OFFLINE_CLOSE));
  assert.ok(![4000, 4002, 4003, 4004, 4005, 4008, 4009].includes(DESKTOP_HANDSHAKE_STALLED_CLOSE));
  // Both ends give the handshake 10s; a missed turn plus the probe uses 6s of
  // it and leaves 4s for the redial and a fresh challenge.
  assert.equal(DESKTOP_HANDSHAKE_STALL_MS + DESKTOP_LIVENESS_PROBE_MS, 6_000);
});

test('offline phone upgrades are rate-limited per device', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-offline-limits-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data') });
  try {
    relay.store.authenticate(DEVICE_ID, '0123456789abcdef');
    const registered = relay.store.registerClient(DEVICE_ID, 'bbbbbbbb', {});
    const origin = `http://127.0.0.1:${relay.port}`;
    const dialLegacyOffline = () =>
      new Promise((resolveOutcome) => {
        const ws = new WebSocket(`ws://127.0.0.1:${relay.port}/ws?token=${registered.token}`, {
          headers: { Origin: origin },
        });
        ws.once('close', (code) => resolveOutcome(code));
        ws.once('unexpected-response', (_request, response) => {
          resolveOutcome(response.statusCode);
          ws.terminate();
        });
        ws.once('error', () => {});
      });
    const dialHeldOffline = () =>
      new Promise((resolveOutcome) => {
        const ws = new WebSocket(`ws://127.0.0.1:${relay.port}/ws?token=${registered.token}&hold=1`, {
          headers: { Origin: origin },
        });
        let sawDesktopGone = false;
        ws.once('message', (raw) => {
          sawDesktopGone = raw.toString() === '{"resync":"desktop-gone"}';
          ws.close(1000);
        });
        ws.once('close', (code) => resolveOutcome({ code, sawDesktopGone }));
        ws.once('unexpected-response', (_request, response) => {
          resolveOutcome({ status: response.statusCode });
          ws.terminate();
        });
        ws.once('error', () => {});
      });
    const legacyCount = Math.floor(MAX_PHONE_CONNECTIONS_PER_MINUTE / 2);
    const heldCount = MAX_PHONE_CONNECTIONS_PER_MINUTE - legacyCount;
    for (let index = 0; index < legacyCount; index++) {
      assert.equal(await dialLegacyOffline(), DESKTOP_OFFLINE_CLOSE);
    }
    for (let index = 0; index < heldCount; index++) {
      assert.deepEqual(await dialHeldOffline(), { code: 1000, sawDesktopGone: true });
    }
    assert.deepEqual(
      await dialHeldOffline(),
      { status: 429 },
      'parked offline phone upgrades are charged to the per-device connect limit'
    );
    assert.equal(
      await dialLegacyOffline(),
      429,
      'legacy offline phone upgrades are charged to the per-device connect limit'
    );
  } finally {
    await relay.close();
  }
});

test('parked offline phones are bounded per device at MAX_PHONE_CLIENTS_PER_DEVICE', async (t) => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-offline-park-limit-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data'), offlineGraceMs: 5_000 });
  // The offline grace runs on a clock that stands still.
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const sockets = [];
  try {
    relay.store.authenticate(DEVICE_ID, '0123456789abcdef');
    const registered = relay.store.registerClient(DEVICE_ID, 'bbbbbbbb', {});
    const origin = `http://127.0.0.1:${relay.port}`;
    const dialParked = () =>
      new Promise((resolveOutcome, rejectOutcome) => {
        const ws = new WebSocket(`ws://127.0.0.1:${relay.port}/ws?token=${registered.token}&hold=1`, {
          headers: { Origin: origin },
        });
        ws.once('message', (raw) => {
          sockets.push(ws);
          resolveOutcome({ status: 101, message: raw.toString(), ws });
        });
        ws.once('unexpected-response', (_request, response) => {
          resolveOutcome({ status: response.statusCode });
          ws.terminate();
        });
        ws.once('error', (error) => {
          if (ws.readyState !== WebSocket.CLOSED) rejectOutcome(error);
        });
      });
    for (let index = 0; index < MAX_PHONE_CLIENTS_PER_DEVICE; index++) {
      const outcome = await dialParked();
      assert.equal(outcome.status, 101);
      assert.equal(outcome.message, '{"resync":"desktop-gone"}');
    }
    assert.equal((await dialParked()).status, 429, 'parked offline phones are bounded');

    const departed = sockets.pop();
    const departedClosed = new Promise((resolveClose) => departed.once('close', resolveClose));
    departed.close(1000);
    await departedClosed;
    const replacement = await dialParked();
    assert.equal(replacement.status, 101, 'closing a parked phone frees its slot');
    assert.equal(replacement.message, '{"resync":"desktop-gone"}');
  } finally {
    t.mock.timers.reset();
    terminateAll(sockets);
    await relay.close();
  }
});

test('legacy offline-closing answers are bounded per device at MAX_PHONE_CLIENTS_PER_DEVICE', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-offline-closing-'));
  const second = await startRelay({ port: 0, dataDir: join(dir, 'data') });
  const raw = [];
  try {
    second.store.authenticate(DEVICE_ID, '0123456789abcdef');
    const registered = second.store.registerClient(DEVICE_ID, 'bbbbbbbb', {});
    const host = `127.0.0.1:${second.port}`;
    const statusOf = () =>
      new Promise((resolveStatus, rejectStatus) => {
        const socket = createConnection(second.port, '127.0.0.1');
        raw.push(socket);
        socket.once('error', rejectStatus);
        socket.once('data', (chunk) => resolveStatus(Number(String(chunk).split(' ')[1])));
        socket.write(
          `GET /ws?token=${registered.token} HTTP/1.1\r\nHost: ${host}\r\nOrigin: http://${host}\r\n` +
            'Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\n' +
            `Sec-WebSocket-Key: ${randomBytes(16).toString('base64')}\r\n\r\n`
        );
      });
    const statuses = [];
    for (let index = 0; index < MAX_PHONE_CLIENTS_PER_DEVICE + 1; index++) statuses.push(await statusOf());
    assert.equal(statuses.filter((status) => status === 101).length, MAX_PHONE_CLIENTS_PER_DEVICE);
    assert.equal(statuses.at(-1), 429, 'offline-closing answers are bounded');
  } finally {
    for (const socket of raw) socket.destroy();
    await second.close();
  }
});

test('a malformed frame on an answered-and-closing socket cannot crash the relay, and frees its slot', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-closing-error-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data') });
  const raw = [];
  try {
    relay.store.authenticate(DEVICE_ID, '0123456789abcdef');
    const registered = relay.store.registerClient(DEVICE_ID, 'bbbbbbbb', {});
    const host = `127.0.0.1:${relay.port}`;
    // Upgrade, never acknowledge the close, and answer with what the relay
    // must reject: a client frame without a mask (WS_ERR_EXPECTED_MASK).
    const misbehave = (token) =>
      new Promise((resolveStatus, rejectStatus) => {
        const socket = createConnection(relay.port, '127.0.0.1');
        raw.push(socket);
        socket.on('error', () => {});
        socket.once('data', (chunk) => {
          const status = Number(String(chunk).split(' ')[1]);
          if (status === 101) socket.write(Buffer.from([0x81, 0x01, 0x41]));
          resolveStatus(status);
        });
        socket.once('close', () => rejectStatus(new Error('closed before answering')));
        socket.write(
          `GET /ws?token=${token} HTTP/1.1\r\nHost: ${host}\r\nOrigin: http://${host}\r\n` +
            'Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\n' +
            `Sec-WebSocket-Key: ${randomBytes(16).toString('base64')}\r\n\r\n`
        );
      });
    // Fill every PC-offline slot with a peer that then sends garbage.
    for (let index = 0; index < MAX_PHONE_CLIENTS_PER_DEVICE; index++) {
      assert.equal(await misbehave(registered.token), 101);
    }
    // The unpaired (4005) answer is the same kind of socket.
    assert.equal(await misbehave('f'.repeat(32)), 101);
    await eventually(() => raw.every((socket) => socket.destroyed));
    // Still serving, and the misbehaving sockets gave their slots back.
    assert.equal((await fetch(`http://${host}/readyz`)).status > 0, true);
    assert.equal(await misbehave(registered.token), 101, 'a cut socket no longer holds a PC-offline slot');
  } finally {
    for (const socket of raw) socket.destroy();
    await relay.close();
  }
});

const basicAuth = (deviceId, secret = '0123456789abcdef') =>
  `Basic ${Buffer.from(`${deviceId}:${secret}`).toString('base64')}`;

const openWebSocket = (url, options) =>
  new Promise((resolve, reject) => {
    const ws = new WebSocket(url, options);
    ws.once('open', () => resolve(ws));
    ws.once('error', reject);
  });

const openDesktopLeg = async (relay, deviceId, sockets) => {
  const desktop = await openWebSocket(`ws://127.0.0.1:${relay.port}/desktop`, {
    headers: { Authorization: basicAuth(deviceId) },
  });
  sockets.push(desktop);
  return desktop;
};

const openPhoneSocket = async (relay, token, sockets) => {
  const phone = await openWebSocket(`ws://127.0.0.1:${relay.port}/ws?token=${token}`, {
    headers: { Origin: `http://127.0.0.1:${relay.port}` },
  });
  sockets.push(phone);
  return phone;
};

/** The phone shim's dispatch for a CLEARTEXT frame, in its own order
 *  (apps/desktop/src/renderer/remote-shim.ts:1195-1246). Only `pong` and
 *  `resync` are handled before decryption; everything else is fed to
 *  decryptJson, which throws for cleartext and closes the socket. An E2EE phone
 *  therefore DISCONNECTS on any refusal that does not ride one of these keys —
 *  which is what a plain `{type:'frame-too-large'}` control frame did. */
const shimCleartextBranch = (frame) => {
  if (frame && typeof frame === 'object' && 'pong' in frame) return 'pong';
  if (frame && typeof frame === 'object' && 'resync' in frame) return 'resync';
  return 'decrypt';
};

test('a desktop superseded with unflushed uplink releases the phone at once', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-supersede-uplink-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data') });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const registered = relay.store.registerClient(deviceId, 'bbbbbbbb', {});
    const stale = await openDesktopLeg(relay, deviceId, sockets);
    const phone = await openPhoneSocket(relay, registered.token, sockets);
    // Half-open: the old desktop stops reading, so the relay's writes to it
    // never flush and the phone's upload stays charged to its uplink.
    stale.pause();
    const before = relayInflightBytes();
    const chunk = Buffer.alloc(32 * 1024, 7);
    for (let index = 0; index < 256; index += 1) phone.send(chunk);
    // Past 2 MiB unflushed toward the stale desktop the phone is no longer read.
    await eventually(() => relayInflightBytes() - before > 2 * 1024 * 1024);

    const fresh = await openDesktopLeg(relay, deviceId, sockets);
    let marker = false;
    fresh.on('message', (raw) => {
      if (Buffer.from(raw).includes('supersede-marker')) marker = true;
    });
    let phoneClose = null;
    phone.on('close', (code) => {
      phoneClose = code;
    });
    phone.send(Buffer.from('supersede-marker'));
    await eventually(() => marker);
    assert.equal(phoneClose, null);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('an oversize frame is a payload error both phone kinds surface', async () => {
  // The default ceiling matches the desktop leg's own budget, so gallery
  // originals still cross as single RPC frames while its media lane is off.
  assert.equal(MAX_FRAME_BYTES, 64 * 1024 * 1024);
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-oversize-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data'), maxFrameBytes: 1024 });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const registered = relay.store.registerClient(deviceId, 'bbbbbbbb', {});
    const desktop = await openDesktopLeg(relay, deviceId, sockets);
    const phone = await openPhoneSocket(relay, registered.token, sockets);
    const small = JSON.stringify({ small: 1 });
    const forwarded = [];
    const smallForwarded = new Promise((resolve) => {
      desktop.on('message', (raw) => {
        const value = jsonOf(raw);
        if (value?.type !== 'frame') return;
        forwarded.push(value.data);
        if (value.data === small) resolve(value.clientId);
      });
    });
    const received = [];
    let answered;
    const answer = new Promise((resolve) => {
      answered = resolve;
    });
    const refusal = new Promise((resolve) => {
      phone.on('message', (raw) => {
        const value = jsonOf(raw);
        if (value === undefined) return;
        received.push(value);
        if (value.error === 'frame-too-large') resolve(value);
        if (value.answered) answered();
      });
    });
    phone.send(JSON.stringify({ big: 'x'.repeat(4096) }));
    const error = await refusal;
    assert.ok(error.bytes > error.limit);
    assert.equal(error.limit, 1024);
    assert.equal(error.resync, 1);
    assert.equal(shimCleartextBranch(error), 'resync');
    // The leg survives: cutting the socket would surface as "relay
    // disconnected" for the whole session over one bad frame.
    phone.send(small);
    const clientId = await smallForwarded;
    assert.deepEqual(forwarded, [small]);
    // The answer reaches the phone behind any second refusal of the bad frame.
    desktop.send(JSON.stringify({ type: 'frame', clientId, data: JSON.stringify({ answered: 1 }) }));
    await answer;
    assert.equal(phone.readyState, WebSocket.OPEN);
    assert.equal(desktop.readyState, WebSocket.OPEN);
    // Exactly one refusal for one bad frame.
    assert.equal(received.filter((value) => value.error === 'frame-too-large').length, 1);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('an oversize desktop frame is answered on that leg and names the client', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-oversize-desktop-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data'), maxFrameBytes: 4096 });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const registered = relay.store.registerClient(deviceId, 'bbbbbbbb', {});
    const desktop = await openDesktopLeg(relay, deviceId, sockets);
    const notices = [];
    let clientId = '';
    desktop.on('message', (raw) => {
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.type === 'client-open') clientId = value.clientId;
      if (value.type === 'frame-too-large') notices.push(value);
    });
    const phone = await openPhoneSocket(relay, registered.token, sockets);
    let delivered = 0;
    phone.on('message', () => {
      delivered += 1;
    });
    await eventually(() => clientId);
    assert.match(clientId, /^[0-9a-f-]{8,64}$/);

    // The phone that made this call is still waiting for an answer, so the
    // refusal has to name the leg it belongs to: only the desktop can produce
    // an answer that phone is able to decrypt.
    desktop.send(JSON.stringify({ type: 'frame', clientId, data: 'y'.repeat(8192) }));
    await eventually(() => notices.length >= 1);
    assert.equal(notices[0].clientId, clientId);
    assert.ok(notices[0].bytes > notices[0].limit);
    assert.equal(notices[0].limit, 4096);

    // Binary envelopes carry the id in a 6-byte header, so it is readable
    // without decoding an oversize payload.
    desktop.send(encodeRelayBinaryFrame({ clientId, data: Buffer.alloc(8192, 1) }));
    await eventually(() => notices.length >= 2);
    assert.equal(notices[1].clientId, clientId);

    // Neither leg is dropped, and nothing oversize reached the phone.
    assert.equal(delivered, 0);
    assert.equal(desktop.readyState, WebSocket.OPEN);
    assert.equal(phone.readyState, WebSocket.OPEN);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('a frame past the ceiling is refused while it is still arriving, once', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-oversize-early-'));
  const relay = await startRelay({
    port: 0,
    dataDir: join(dir, 'data'),
    maxFrameBytes: 64 * 1024,
    // Transport capacity, the point past which ws destroys the socket instead
    // of delivering anything.
    maxPayloadBytes: 256 * 1024,
    ingressWindowBytes: 8 * 1024,
  });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const registered = relay.store.registerClient(deviceId, 'bbbbbbbb', {});
    const desktop = await openDesktopLeg(relay, deviceId, sockets);
    let forwarded = 0;
    desktop.on('message', (raw) => {
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.type === 'frame') forwarded += 1;
    });
    const phone = await openPhoneSocket(relay, registered.token, sockets);
    const refusals = [];
    phone.on('message', (raw) => {
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.error === 'frame-too-large') refusals.push(value);
    });
    let closeCode = null;
    phone.on('close', (code) => {
      closeCode = code;
    });
    // This leg states what its receiver takes, so the ceiling below is this
    // relay's own policy rather than the floor an undeclared leg is held to.
    await declareDesktopLanes(desktop, { maxPayloadBytes: 1024 * 1024 });
    const oversize = 4 * 1024 * 1024;
    const { header, masked } = maskedTextFrame('x'.repeat(oversize));
    phone._socket.write(Buffer.concat([header, masked.subarray(0, 64 * 1024)]));
    await eventually(() => refusals.length >= 1);
    assert.equal(refusals.length, 1);
    // Like for like: application payload bytes against the application limit,
    // and the size declared for this message rather than the part that landed.
    assert.equal(refusals[0].bytes, oversize);
    assert.equal(refusals[0].limit, 64 * 1024);
    // Nothing was delivered, and nothing ever will be.
    assert.equal(forwarded, 0);
    await eventually(() => closeCode !== null);
    // The refusal precedes the transport's own answer, and is not repeated.
    assert.equal(closeCode, 1009);
    assert.equal(refusals.length, 1);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('a frame at exactly the ceiling is forwarded, never warned about', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-exact-limit-'));
  const limit = 64 * 1024;
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data'), maxFrameBytes: limit });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const registered = relay.store.registerClient(deviceId, 'bbbbbbbb', {});
    const desktop = await openDesktopLeg(relay, deviceId, sockets);
    const arrived = [];
    desktop.on('message', (raw) => {
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.type === 'frame') arrived.push(value.data);
    });
    const phone = await openPhoneSocket(relay, registered.token, sockets);
    const refusals = [];
    phone.on('message', (raw) => {
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.error === 'frame-too-large') refusals.push(value);
    });

    // A leg that states its receiver is held to this relay's policy ceiling.
    await declareDesktopLanes(desktop, { maxPayloadBytes: 1024 * 1024 });
    // Exactly at the ceiling is SUPPORTED traffic. A meter counting raw wire
    // bytes charges this frame its 14-byte header and mask key too, warns the
    // desktop about a payload that was never oversize, and forwards it anyway.
    const exact = 'e'.repeat(limit);
    phone.send(exact);
    await eventually(() => arrived.length >= 1);
    assert.equal(arrived.length, 1);
    assert.equal(arrived[0], exact);
    assert.deepEqual(refusals, []);

    // One byte over is refused, once, with numbers the desktop can compare
    // against the size it recorded for the call.
    phone.send('e'.repeat(limit + 1));
    await eventually(() => refusals.length >= 1);
    await delay(200);
    assert.equal(refusals.length, 1);
    assert.equal(refusals[0].bytes, limit + 1);
    assert.equal(refusals[0].limit, limit);
    assert.equal(arrived.length, 1);
    assert.equal(phone.readyState, WebSocket.OPEN);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('a nested clientId in the payload never attributes a refusal', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-oversize-spoof-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data'), maxFrameBytes: 4096 });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const registered = relay.store.registerClient(deviceId, 'bbbbbbbb', {});
    const desktop = await openDesktopLeg(relay, deviceId, sockets);
    const notices = [];
    const opened = new Promise((resolve) => {
      desktop.on('message', (raw) => {
        const value = jsonOf(raw);
        if (value === undefined) return;
        if (value.type === 'client-open') resolve(value.clientId);
        if (value.type === 'frame-too-large') notices.push(value);
      });
    });
    const phone = await openPhoneSocket(relay, registered.token, sockets);
    const clientId = await opened;
    // A payload is attacker-shaped bytes. This one carries a `clientId` field
    // of its own, which a prefix SEARCH would report as the route.
    const nested = '{\\"clientId\\":\\"aaaaaaaa\\"}';

    // Envelope field first: the top-level id is the route, and it wins.
    desktop.send(`{"type":"frame","clientId":"${clientId}","data":"${nested}${'y'.repeat(8192)}"}`);
    await eventually(() => notices.length >= 1);
    assert.equal(notices[0].clientId, clientId);

    const hostile = `{"type":"frame","data":"${nested}${'y'.repeat(8192)}","clientId":"${clientId}"}`;
    desktop.send(hostile);
    await eventually(() => notices.length >= 2);
    assert.equal(notices[1].clientId, JSON.parse(hostile).clientId);
    assert.equal(notices[1].clientId, clientId);
    assert.notEqual(notices[1].clientId, 'aaaaaaaa');
    // The size is still exact, so the desktop can still recognise the call.
    assert.equal(notices[1].bytes, Buffer.byteLength(hostile));
    assert.equal(notices[1].limit, 4096);
    assert.equal(desktop.readyState, WebSocket.OPEN);
    assert.equal(phone.readyState, WebSocket.OPEN);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('a burst of control frames pins no ingress reservation', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-ingress-control-'));
  const relay = await startRelay({
    port: 0,
    dataDir: join(dir, 'data'),
    // Smaller than a 125-byte control frame (yet above 'after-the-burst'): if
    // control frames counted as message bytes at all, either a single frame or
    // the burst total would reserve — and never give it back.
    ingressWindowBytes: 64,
    ingressReservationBytes: 1024 * 1024,
    maxIngressBytes: 2 * 1024 * 1024,
  });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const registered = relay.store.registerClient(deviceId, 'bbbbbbbb', {});
    const desktop = await openDesktopLeg(relay, deviceId, sockets);
    const arrived = [];
    desktop.on('message', (raw) => {
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.type === 'frame') arrived.push(value.data);
    });
    const phone = await openPhoneSocket(relay, registered.token, sockets);
    await delay(100);
    resetRelayIngressStats();

    // Stay below ws's default maxPendingAutoPongs (60) so automatic pong
    // flooding protection stays active, while pushing >12 KiB of control-frame
    // payload (both pings and unsolicited pongs) ahead of the data frame.
    const controlPayload = Buffer.alloc(125, 0x50);
    for (let index = 0; index < 50; index += 1) {
      phone.ping(controlPayload);
      phone.pong(controlPayload);
    }
    // The stream is ordered, so this frame landing means every control frame
    // ahead of it has been metered.
    phone.send('after-the-burst');
    await eventually(() => arrived.length >= 1);
    assert.deepEqual(arrived, ['after-the-burst']);

    const stats = relayIngressStats();
    // Control frames are answered by ws and never become a message: they hold
    // no memory, so they are charged nothing and pin nothing.
    assert.equal(stats.peak, 0);
    assert.equal(stats.reserved, 0);
    assert.equal(stats.waiting, 0);
    assert.equal(stats.deferrals, 0);
    assert.equal(phone.readyState, WebSocket.OPEN);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('a message that cannot be enveloped for the desktop is refused, not delivered', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-uplink-envelope-'));
  const limit = 64 * 1024;
  const relay = await startRelay({
    port: 0,
    dataDir: join(dir, 'data'),
    maxFrameBytes: limit,
    // The desktop leg's receiver, sized exactly like this relay's ceiling —
    // the shipped desktop cap (apps/desktop/src/main/remote-relay.ts).
    uplinkCapacityBytes: limit,
  });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const registered = relay.store.registerClient(deviceId, 'bbbbbbbb', {});
    const desktop = await openWebSocket(`ws://127.0.0.1:${relay.port}/desktop`, {
      headers: { Authorization: basicAuth(deviceId) },
      // The desktop receiver is what kills the shared leg, so the probe has it.
      maxPayload: limit,
    });
    sockets.push(desktop);
    let desktopClose = null;
    desktop.on('close', (code) => {
      desktopClose = code;
    });
    let forwarded = 0;
    desktop.on('message', (raw, isBinary) => {
      if (isBinary) {
        forwarded += 1;
        return;
      }
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.type === 'frame') forwarded += 1;
    });
    const phone = await openPhoneSocket(relay, registered.token, sockets);
    const refusals = [];
    phone.on('message', (raw) => {
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.error === 'frame-too-large') refusals.push(value);
    });

    // Comfortably inside the desktop's cap even after enveloping: unchanged.
    phone.send(Buffer.alloc(32 * 1024, 7));
    await eventually(() => forwarded >= 1);
    assert.equal(forwarded, 1);

    // Exactly at this relay's ceiling. The routing header rides on top, so the
    // frame the relay would SEND is past the desktop receiver, which answers by
    // destroying the socket every phone on this desktop shares.
    phone.send(Buffer.alloc(limit, 9));
    await eventually(() => refusals.length >= 1);
    assert.equal(refusals.length, 1);
    assert.equal(refusals[0].bytes, limit);
    // The limit quoted is what would have fitted through that envelope.
    assert.ok(refusals[0].limit < limit);
    await delay(200);
    assert.equal(forwarded, 1);
    assert.equal(desktopClose, null);
    assert.equal(desktop.readyState, WebSocket.OPEN);
    assert.equal(phone.readyState, WebSocket.OPEN);

    // Text rides a JSON envelope, whose escaping grows the message: that growth
    // is measured too, not assumed away.
    const quotes = '"'.repeat(48 * 1024);
    phone.send(quotes);
    await eventually(() => refusals.length >= 2);
    assert.equal(refusals.length, 2);
    assert.equal(refusals[1].bytes, Buffer.byteLength(quotes));
    assert.ok(refusals[1].limit < Buffer.byteLength(quotes));
    await delay(150);
    assert.equal(forwarded, 1);
    assert.equal(desktopClose, null);
    assert.equal(phone.readyState, WebSocket.OPEN);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('messages coalesced into one read are refused at most once each', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-coalesced-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data'), maxFrameBytes: 4096 });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const registered = relay.store.registerClient(deviceId, 'bbbbbbbb', {});
    const desktop = await openDesktopLeg(relay, deviceId, sockets);
    const notices = [];
    const opened = new Promise((resolve) => {
      desktop.on('message', (raw) => {
        const value = jsonOf(raw);
        if (value === undefined) return;
        if (value.type === 'client-open') resolve(value.clientId);
        if (value.type === 'frame-too-large') notices.push(value);
      });
    });
    const phone = await openPhoneSocket(relay, registered.token, sockets);
    const received = [];
    phone.on('message', (raw) => received.push(String(raw)));
    const clientId = await opened;

    const oversize = `{"type":"frame","clientId":"${clientId}","data":"${'y'.repeat(5000)}"}`;
    const ordinary = `{"type":"frame","clientId":"${clientId}","data":"ok"}`;
    const first = maskedTextFrame(oversize);
    const second = maskedTextFrame(ordinary);
    desktop._socket.write(Buffer.concat([first.header, first.masked, second.header, second.masked]));

    await eventually(() => received.length >= 1);
    // The ordinary message rode through untouched...
    assert.deepEqual(received, ['ok']);
    await eventually(() => notices.length >= 1);
    await delay(200);
    // ...and the oversize one was refused exactly once, at its own size.
    assert.equal(notices.length, 1);
    assert.equal(notices[0].bytes, Buffer.byteLength(oversize));
    assert.equal(notices[0].limit, 4096);
    assert.equal(notices[0].clientId, clientId);
    assert.equal(desktop.readyState, WebSocket.OPEN);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('a fragmented message past transport capacity is refused before the close', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-fragmented-'));
  const relay = await startRelay({
    port: 0,
    dataDir: join(dir, 'data'),
    maxFrameBytes: 64 * 1024,
    maxPayloadBytes: 256 * 1024,
  });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const registered = relay.store.registerClient(deviceId, 'bbbbbbbb', {});
    const desktop = await openDesktopLeg(relay, deviceId, sockets);
    let closeCode = null;
    desktop.on('close', (code) => {
      closeCode = code;
    });
    const notices = [];
    const opened = new Promise((resolve) => {
      desktop.on('message', (raw) => {
        const value = jsonOf(raw);
        if (value === undefined) return;
        if (value.type === 'client-open') resolve(value.clientId);
        if (value.type === 'frame-too-large') notices.push(value);
      });
    });
    await openPhoneSocket(relay, registered.token, sockets);
    const clientId = await opened;

    // A message split across frames only overruns the transport on a LATER
    // fragment, so a check that looks at single frames never sees it coming and
    // the leg dies with 1009 and no explanation at all.
    const fragment = 200 * 1024;
    const head = `{"type":"frame","clientId":"${clientId}","data":"`;
    const first = maskedTextFrame(head + 'y'.repeat(fragment - head.length), { fin: false });
    const second = maskedTextFrame('z'.repeat(fragment), { opcode: 0x0, fin: true });
    desktop._socket.write(Buffer.concat([first.header, first.masked]));
    await delay(150);
    // The first fragment is within capacity: nothing to say yet.
    assert.deepEqual(notices, []);

    desktop._socket.write(Buffer.concat([second.header, second.masked]));
    await eventually(() => notices.length >= 1);
    assert.equal(notices.length, 1);
    // Everything the sender declared for this message, against the application
    // ceiling it broke.
    assert.equal(notices[0].bytes, fragment * 2);
    assert.equal(notices[0].limit, 64 * 1024);
    assert.equal(notices[0].clientId, undefined);
    assert.notEqual(notices[0].clientId, clientId);
    await eventually(() => closeCode !== null);
    assert.equal(closeCode, 1009);
    assert.equal(notices.length, 1);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('a declared frame that never completes is not described as a message', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-declared-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data'), maxFrameBytes: 4096 });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const registered = relay.store.registerClient(deviceId, 'bbbbbbbb', {});
    const desktop = await openDesktopLeg(relay, deviceId, sockets);
    let forwarded = 0;
    desktop.on('message', (raw) => {
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.type === 'frame') forwarded += 1;
    });
    const phone = await openPhoneSocket(relay, registered.token, sockets);
    const refusals = [];
    phone.on('message', (raw) => {
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.error === 'frame-too-large') refusals.push(value);
    });

    // 5000 bytes promised, 512 handed over. A declaration is not a message: as
    // long as the transport can still carry it, nothing is refused, because
    // nothing has been said yet.
    const declared = 5000;
    const { header, masked } = maskedTextFrame('q'.repeat(declared));
    phone._socket.write(Buffer.concat([header, masked.subarray(0, 512)]));
    await delay(300);
    assert.deepEqual(refusals, []);
    assert.equal(forwarded, 0);
    assert.equal(phone.readyState, WebSocket.OPEN);

    // Completing it makes the message real, and it is refused once, at the size
    // that actually arrived.
    phone._socket.write(masked.subarray(512));
    await eventually(() => refusals.length >= 1);
    await delay(150);
    assert.equal(refusals.length, 1);
    assert.equal(refusals[0].bytes, declared);
    assert.equal(refusals[0].limit, 4096);
    assert.equal(forwarded, 0);
    assert.equal(phone.readyState, WebSocket.OPEN);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

/** Declare a desktop leg's lanes and wait until the relay has taken the declaration. */
const declareDesktopLanes = async (desktop, lanes) => {
  desktop.send(JSON.stringify({ type: 'desktop-lanes', media: false, ...lanes }));
  await handled(desktop);
};

test('configuration may only lower a declared capacity; an undeclared leg gets the floor', () => {
  assert.equal(uplinkCapacityFor(64 * 1024, 128 * 1024), 64 * 1024);
  assert.equal(uplinkCapacityFor(256 * 1024, 128 * 1024), 128 * 1024);
  assert.equal(uplinkCapacityFor(undefined, 128 * 1024), UNDECLARED_CAPACITY_BYTES);
  assert.equal(uplinkCapacityFor(undefined, MAX_UPLINK_CAPACITY_BYTES), UNDECLARED_CAPACITY_BYTES);
  assert.equal(uplinkCapacityFor(0, 128 * 1024), UNDECLARED_CAPACITY_BYTES);
});

test('a desktop leg is held to the capacity it declares, not to configuration', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-capacity-skew-'));
  const relay = await startRelay({
    port: 0,
    dataDir: join(dir, 'data'),
    maxFrameBytes: 128 * 1024,
    // Configured larger than the leg below can actually receive: version skew,
    // or simply a stale number in a unit file.
    uplinkCapacityBytes: 128 * 1024,
  });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const registered = relay.store.registerClient(deviceId, 'bbbbbbbb', {});
    const desktop = await openWebSocket(`ws://127.0.0.1:${relay.port}/desktop`, {
      headers: { Authorization: basicAuth(deviceId) },
      // What this leg REALLY accepts.
      maxPayload: 64 * 1024,
    });
    sockets.push(desktop);
    let closeCode = null;
    desktop.on('close', (code) => {
      closeCode = code;
    });
    const arrived = [];
    desktop.on('message', (raw, isBinary) => {
      if (isBinary) arrived.push(decodeRelayBinaryFrame(raw).data.length);
    });
    await declareDesktopLanes(desktop, { maxPayloadBytes: 64 * 1024 });
    const phone = await openPhoneSocket(relay, registered.token, sockets);
    const refusals = [];
    phone.on('message', (raw) => {
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.error === 'frame-too-large') refusals.push(value);
    });

    // At the configured capacity but past the DECLARED one: forwarding this is
    // a 1006 for every phone on that desktop, so it is a payload error here.
    phone.send(Buffer.alloc(64 * 1024, 9));
    await eventually(() => refusals.length >= 1);
    assert.equal(refusals.length, 1);
    assert.equal(refusals[0].bytes, 64 * 1024);
    // The ceiling is the declared capacity minus the fixed routing header.
    assert.equal(refusals[0].limit, 64 * 1024 - 42);
    await delay(200);
    assert.deepEqual(arrived, []);
    assert.equal(closeCode, null);
    assert.equal(desktop.readyState, WebSocket.OPEN);
    assert.equal(phone.readyState, WebSocket.OPEN);

    // What the leg CAN take still flows, untouched.
    phone.send(Buffer.alloc(60 * 1024, 3));
    await eventually(() => arrived.length >= 1);
    assert.deepEqual(arrived, [60 * 1024]);
    assert.equal(refusals.length, 1);
    assert.equal(closeCode, null);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('the refused limit is a stable property of the path, and is honoured', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-stable-limit-'));
  const relay = await startRelay({
    port: 0,
    dataDir: join(dir, 'data'),
    maxFrameBytes: 1024 * 1024,
    uplinkCapacityBytes: 64 * 1024,
  });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const registered = relay.store.registerClient(deviceId, 'bbbbbbbb', {});
    const desktop = await openDesktopLeg(relay, deviceId, sockets);
    const arrived = [];
    desktop.on('message', (raw) => {
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.type === 'frame') arrived.push(value.data);
    });
    await declareDesktopLanes(desktop, { maxPayloadBytes: 64 * 1024 });
    const phone = await openPhoneSocket(relay, registered.token, sockets);
    const refusals = [];
    phone.on('message', (raw) => {
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.error === 'frame-too-large') refusals.push(value);
    });

    const size = 48 * 1024;
    phone.send('"'.repeat(size));
    await eventually(() => refusals.length >= 1);
    phone.send('a'.repeat(size));
    await eventually(() => refusals.length >= 2);
    assert.equal(refusals.length, 2);
    assert.equal(refusals[0].bytes, size);
    assert.equal(refusals[1].bytes, size);
    assert.equal(refusals[0].limit, refusals[1].limit);
    const learned = refusals[0].limit;

    // The learned number is honoured in both directions. The worst content the
    // path can be handed, at exactly that size, is carried...
    const worst = '"'.repeat(learned);
    phone.send(worst);
    await eventually(() => arrived.length >= 1);
    assert.equal(arrived.length, 1);
    assert.equal(arrived[0], worst);
    assert.equal(refusals.length, 2);

    // ...and nothing above it is, however harmless it looks. A client that
    // stops at the learned limit therefore never withholds traffic this relay
    // would have accepted, and never sends any it would refuse.
    phone.send('a'.repeat(learned + 1));
    await eventually(() => refusals.length >= 3);
    assert.equal(refusals.length, 3);
    assert.equal(refusals[2].bytes, learned + 1);
    assert.equal(refusals[2].limit, learned);
    await delay(150);
    assert.equal(arrived.length, 1);
    assert.equal(phone.readyState, WebSocket.OPEN);
    assert.equal(desktop.readyState, WebSocket.OPEN);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('uplink text ceiling reaches the binary ceiling only on a text-frame leg', () => {
  const uuid = randomUUID();
  const jsonPath = uplinkCeilings({ capacity: MAX_WS_PAYLOAD_BYTES, clientId: uuid });
  assert.equal(jsonPath.binary, MAX_FRAME_BYTES);
  assert.ok(jsonPath.text < MAX_FRAME_BYTES);
  const framedPath = uplinkCeilings({
    capacity: MAX_WS_PAYLOAD_BYTES,
    clientId: uuid,
    textFrames: true,
  });
  assert.equal(framedPath.text, MAX_FRAME_BYTES);
});

test('a declared text-frame leg carries text in the envelope that cannot inflate', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-text-frames-'));
  const capacity = 256 * 1024;
  const relay = await startRelay({
    port: 0,
    dataDir: join(dir, 'data'),
    maxFrameBytes: 1024 * 1024,
    uplinkCapacityBytes: capacity,
  });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const registered = relay.store.registerClient(deviceId, 'bbbbbbbb', {});
    const desktop = await openDesktopLeg(relay, deviceId, sockets);
    const received = [];
    desktop.on('message', (raw, isBinary) => {
      if (isBinary) {
        const frame = decodeRelayBinaryFrame(raw);
        received.push({
          form: frame.text ? 'text-binary' : 'binary',
          clientId: frame.clientId,
          data: frame.text ? Buffer.from(frame.data).toString('utf8') : frame.data,
        });
        return;
      }
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.type === 'frame') received.push({ form: 'json', data: value.data });
    });
    await declareDesktopLanes(desktop, { maxPayloadBytes: capacity, textFrames: 1 });
    const phone = await openPhoneSocket(relay, registered.token, sockets);
    const refusals = [];
    phone.on('message', (raw) => {
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.error === 'frame-too-large') refusals.push(value);
    });

    const payload = '"'.repeat(100 * 1024);
    phone.send(payload);
    await eventually(() => received.length >= 1);
    assert.equal(received.length, 1);
    assert.equal(received[0].form, 'text-binary');
    assert.equal(received[0].data, payload);
    assert.deepEqual(refusals, []);

    // The text ceiling on that leg IS the binary one now, and past it the
    // refusal is still exactly one.
    phone.send('a'.repeat(capacity));
    await eventually(() => refusals.length >= 1);
    await delay(150);
    assert.equal(refusals.length, 1);
    assert.equal(refusals[0].bytes, capacity);
    assert.equal(refusals[0].limit, capacity - 42);
    assert.equal(received.length, 1);
    assert.equal(phone.readyState, WebSocket.OPEN);
    assert.equal(desktop.readyState, WebSocket.OPEN);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('capacity configuration is clamped on both inputs and normalises nonsense', () => {
  const gigabyte = 1024 * 1024 * 1024;
  // Neither a peer's claim nor an operator's configuration can raise this relay
  // above the largest frame its own protocol works in.
  assert.equal(uplinkCapacityFor(gigabyte, gigabyte), MAX_UPLINK_CAPACITY_BYTES);
  assert.equal(uplinkCapacityFor(gigabyte, undefined), MAX_UPLINK_CAPACITY_BYTES);
  assert.equal(uplinkCapacityFor(Number.MAX_SAFE_INTEGER, Number.MAX_SAFE_INTEGER), MAX_UPLINK_CAPACITY_BYTES);
  // An undeclared leg stays at the conservative floor however large the
  // configured clamp is: a capacity nobody declared is a capacity nobody
  // promised.
  assert.equal(UNDECLARED_CAPACITY_BYTES, 64 * 1024);
  assert.equal(uplinkCapacityFor(undefined, gigabyte), UNDECLARED_CAPACITY_BYTES);
  // Malformed values are normalised HERE, never carried onward — this is the
  // one place a capacity enters the relay, so the number every path reads is
  // the number every path publishes.
  assert.equal(uplinkCapacityFor(NaN, NaN), UNDECLARED_CAPACITY_BYTES);
  assert.equal(uplinkCapacityFor(Infinity, Infinity), UNDECLARED_CAPACITY_BYTES);
  assert.equal(uplinkCapacityFor(-1, 128 * 1024), UNDECLARED_CAPACITY_BYTES);
  assert.equal(uplinkCapacityFor('nonsense', 128 * 1024), UNDECLARED_CAPACITY_BYTES);
  assert.equal(uplinkCapacityFor(128 * 1024, -1), 128 * 1024);
  assert.equal(uplinkCapacityFor(65_536.9, 128 * 1024), 65_536);
  // A capacity too small to carry the relay's own routing envelope is not a
  // usable declaration: it normalises up to the protocol minimum instead of
  // publishing a ceiling of zero that an empty message would still overrun.
  assert.equal(uplinkCapacityFor(10, gigabyte), 1024);
});

test('a claim is trusted on the connection that made it, and on no other', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-overstated-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data'), maxFrameBytes: 1024 * 1024 });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const registered = relay.store.registerClient(deviceId, 'bbbbbbbb', {});
    // This leg ENFORCES 64 KiB and CLAIMS 128 KiB: a lie, or a build whose
    // declaration drifted from its own receiver.
    const openDesktop = async ({ receives = 64 * 1024, declares = 128 * 1024 } = {}) => {
      const ws = await openWebSocket(`ws://127.0.0.1:${relay.port}/desktop`, {
        headers: { Authorization: basicAuth(deviceId) },
        maxPayload: receives,
      });
      sockets.push(ws);
      ws.send(JSON.stringify({ type: 'desktop-lanes', media: false, maxPayloadBytes: declares }));
      return ws;
    };
    const first = await openDesktop();
    let firstClosed = null;
    first.on('close', (code) => {
      firstClosed = code;
    });
    const phone = await openPhoneSocket(relay, registered.token, sockets);
    let phoneClosed = null;
    phone.on('close', (code) => {
      phoneClosed = code;
    });
    const refusals = [];
    phone.on('message', (raw) => {
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.error === 'frame-too-large') refusals.push(value);
    });
    await handled(first);

    // Inside the claim, past the real receiver.
    phone.send(Buffer.alloc(64 * 1024, 1));
    await eventually(() => firstClosed !== null);
    assert.ok(firstClosed !== null);
    assert.deepEqual(refusals, []);
    assert.equal(phoneClosed, null);
    assert.equal(phone.readyState, WebSocket.OPEN);

    const second = await openDesktop();
    let secondClosed = null;
    second.on('close', (code) => {
      secondClosed = code;
    });
    await handled(second);
    phone.send(Buffer.alloc(64 * 1024, 2));
    await eventually(() => secondClosed !== null);
    assert.ok(secondClosed !== null);
    assert.deepEqual(refusals, []);
    assert.equal(phoneClosed, null);
    assert.equal(phone.readyState, WebSocket.OPEN);

    // An honest claim on a fresh connection is a new statement and is trusted
    // in full, with no penalty inherited from either failure before it: there
    // is nowhere in this relay for one to have been recorded.
    const third = await openDesktop({ receives: 256 * 1024, declares: 256 * 1024 });
    const recovered = [];
    third.on('message', (raw, isBinary) => {
      if (isBinary) recovered.push(decodeRelayBinaryFrame(raw).data.length);
    });
    await handled(third);
    phone.send(Buffer.alloc(64 * 1024, 3));
    await eventually(() => recovered.length >= 1);
    assert.deepEqual(recovered, [64 * 1024]);
    assert.deepEqual(refusals, []);
    assert.equal(third.readyState, WebSocket.OPEN);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('the text envelope is acknowledged per connection, never inferred', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-text-ack-'));
  // The desktop reviewer's repro: a receiver that takes 4400 bytes and a
  // 3050-byte text message, which only fits when the wrapper is the fixed one.
  const capacity = 4400;
  const relay = await startRelay({
    port: 0,
    dataDir: join(dir, 'data'),
    maxFrameBytes: 1024 * 1024,
    uplinkCapacityBytes: capacity,
  });
  const sockets = [];
  const openLeg = async (deviceId, lanes) => {
    // The capabilities frame can share a read with the handshake response, so
    // the listener goes on BEFORE the socket opens or the frame is lost.
    const ws = new WebSocket(`ws://127.0.0.1:${relay.port}/desktop`, {
      headers: { Authorization: basicAuth(deviceId) },
    });
    sockets.push(ws);
    const capabilities = [];
    const arrived = [];
    ws.on('message', (raw, isBinary) => {
      if (isBinary) {
        const frame = decodeRelayBinaryFrame(raw);
        arrived.push({
          form: frame.text ? 'text-binary' : 'binary',
          data: frame.text ? Buffer.from(frame.data).toString('utf8') : frame.data,
        });
        return;
      }
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.type === 'relay-capabilities') capabilities.push(value);
      if (value.type === 'frame') arrived.push({ form: 'json', data: value.data });
    });
    await new Promise((resolve, reject) => {
      ws.once('open', resolve);
      ws.once('error', reject);
    });
    ws.send(JSON.stringify({ type: 'desktop-lanes', media: false, ...lanes }));
    await handled(ws);
    return { ws, capabilities, arrived };
  };
  const openPhone = async (deviceId) => {
    const registered = relay.store.registerClient(deviceId, 'bbbbbbbb', {});
    const phone = await openPhoneSocket(relay, registered.token, sockets);
    const refusals = [];
    phone.on('message', (raw) => {
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.error === 'frame-too-large') refusals.push(value);
    });
    await delay(100);
    return { phone, refusals };
  };
  try {
    // A leg that declares nothing is answered with nothing extra: one
    // capabilities frame, and no acknowledgement to infer anything from.
    const legacyId = randomUUID();
    relay.store.authenticate(legacyId, '0123456789abcdef');
    const legacy = await openLeg(legacyId, {});
    assert.equal(legacy.capabilities.length, 1);
    assert.equal(legacy.capabilities[0].binaryFrames, 1);
    assert.equal(legacy.capabilities[0].textFrames, undefined);
    assert.equal(legacy.capabilities[0].uplinkCapacityBytes, capacity);
    assert.equal(legacy.capabilities[0].uplinkBinaryCeilingBytes, capacity - 42);
    // JSON worst case, floor((4400 - 76) / 6): the ceiling the reviewer measured.
    assert.equal(legacy.capabilities[0].uplinkTextCeilingBytes, 720);

    const legacyPhone = await openPhone(legacyId);
    legacyPhone.phone.send('t'.repeat(3050));
    await eventually(() => legacyPhone.refusals.length >= 1);
    // Published equals enforced: the frame a fixed-wrapper guess would have
    // passed is refused at exactly the advertised ceiling, and never forwarded.
    assert.equal(legacyPhone.refusals.length, 1);
    assert.equal(legacyPhone.refusals[0].limit, legacy.capabilities[0].uplinkTextCeilingBytes);
    assert.deepEqual(legacy.arrived, []);

    // A leg that declares the text envelope is answered on that connection.
    const modernId = randomUUID();
    relay.store.authenticate(modernId, '0123456789abcdef');
    const modern = await openLeg(modernId, { textFrames: 1, maxPayloadBytes: capacity });
    assert.equal(modern.capabilities.length, 2);
    const ack = modern.capabilities[1];
    assert.equal(ack.textFrames, 1);
    assert.equal(ack.uplinkCapacityBytes, capacity);
    assert.equal(ack.uplinkBinaryCeilingBytes, capacity - 42);
    // With the acknowledgement the text path IS the binary path.
    assert.equal(ack.uplinkTextCeilingBytes, capacity - 42);

    const modernPhone = await openPhone(modernId);
    const payload = 't'.repeat(3050);
    modernPhone.phone.send(payload);
    await eventually(() => modern.arrived.length >= 1);
    assert.deepEqual(modern.arrived, [{ form: 'text-binary', data: payload }]);
    assert.deepEqual(modernPhone.refusals, []);

    // ...and the acknowledged ceiling is what that leg enforces, too.
    modernPhone.phone.send('t'.repeat(capacity));
    await eventually(() => modernPhone.refusals.length >= 1);
    assert.equal(modernPhone.refusals.length, 1);
    assert.equal(modernPhone.refusals[0].limit, ack.uplinkTextCeilingBytes);
    assert.equal(modern.arrived.length, 1);
    assert.equal(modern.ws.readyState, WebSocket.OPEN);
    assert.equal(legacy.ws.readyState, WebSocket.OPEN);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('a close the relay cannot attribute accuses no client', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-blameless-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data'), maxFrameBytes: 1024 * 1024 });
  const sockets = [];
  const deviceId = randomUUID();
  const origin = `http://127.0.0.1:${relay.port}`;
  const openPhone = async (clientId) => {
    const registered = relay.store.registerClient(deviceId, clientId, {});
    const phone = await openWebSocket(`ws://127.0.0.1:${relay.port}/ws?token=${registered.token}`, {
      headers: { Origin: origin },
    });
    sockets.push(phone);
    const refusals = [];
    phone.on('message', (raw) => {
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.error === 'frame-too-large') refusals.push(value);
    });
    return { phone, refusals };
  };
  try {
    relay.store.authenticate(deviceId, '0123456789abcdef');
    // Enforces 64 KiB, claims 128 KiB.
    const desktop = await openWebSocket(`ws://127.0.0.1:${relay.port}/desktop`, {
      headers: { Authorization: basicAuth(deviceId) },
      maxPayload: 64 * 1024,
    });
    sockets.push(desktop);
    let desktopClosed = null;
    desktop.on('close', (code) => {
      desktopClosed = code;
    });
    desktop.send(
      JSON.stringify({
        type: 'desktop-lanes',
        media: false,
        maxPayloadBytes: 128 * 1024,
      })
    );
    await handled(desktop);
    const attacker = await openPhone('aa000001');
    const victim = await openPhone('aa000002');

    // The receiver stops reading, so both frames queue behind it. The one it
    // eventually refuses is the FIRST — while the LARGEST belongs to somebody
    // else entirely.
    desktop.pause();
    attacker.phone.send(Buffer.alloc(70 * 1024, 1));
    await handled(attacker.phone);
    victim.phone.send(Buffer.alloc(100 * 1024, 2));
    await handled(victim.phone);
    const told = Promise.all([desktopGone(attacker.phone), desktopGone(victim.phone)]);
    desktop.resume();
    await eventually(() => desktopClosed !== null);
    // The relay has seen that close once it tells the phones, and nothing it said beside that is still on its way.
    await told;
    await Promise.all([handled(attacker.phone), handled(victim.phone)]);

    // Neither phone is accused: an accusation the relay cannot prove shrinks
    // the wrong client's path, and one client must never degrade another's.
    assert.deepEqual(victim.refusals, []);
    assert.deepEqual(attacker.refusals, []);
    assert.equal(victim.phone.readyState, WebSocket.OPEN);
    assert.equal(attacker.phone.readyState, WebSocket.OPEN);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('a critical fan-out defers what the box cannot carry and closes no healthy leg', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-fanout-'));
  // Real sockets against a box budget that cannot hold this broadcast for all
  // 32 legs at once — the shape that used to close 30 of them with 4009.
  const relay = await startRelay({
    port: 0,
    dataDir: join(dir, 'data'),
    maxInflightBytes: 256 * 1024,
  });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const desktop = await openDesktopLeg(relay, deviceId, sockets);
    const origin = `http://127.0.0.1:${relay.port}`;
    const legs = [];
    for (let index = 0; index < MAX_PHONE_CLIENTS_PER_DEVICE; index += 1) {
      const registered = relay.store.registerClient(deviceId, index.toString(16).padStart(8, '0'), {});
      const phone = await openWebSocket(`ws://127.0.0.1:${relay.port}/ws?token=${registered.token}`, {
        headers: { Origin: origin },
      });
      sockets.push(phone);
      const leg = { socket: phone, payloads: 0, hints: 0, closed: null };
      phone.on('message', (raw) => {
        const text = String(raw);
        if (text.startsWith('{"resync"')) leg.hints += 1;
        else leg.payloads += 1;
      });
      phone.on('close', (code) => {
        leg.closed = code;
      });
      legs.push(leg);
    }
    const baseline = relayInflightBytes();
    // Critical: a full snapshot is the recovery frame, so it is never dropped
    // silently — but the whole fan-out runs before ONE flush callback can
    // release, so the ceiling it fills is the loop's own doing.
    desktop.send(
      JSON.stringify({
        type: 'broadcast',
        critical: true,
        data: 'x'.repeat(120 * 1024),
      })
    );
    await eventually(() => legs.every((leg) => leg.payloads + leg.hints > 0));

    const served = legs.filter((leg) => leg.payloads > 0).length;
    const deferred = legs.filter((leg) => leg.hints > 0).length;
    // The ceiling really was reached: 2 × 120 KiB fits in 256 KiB, the rest
    // does not.
    assert.equal(served, 2);
    assert.equal(deferred, legs.length - served);
    // Every leg is still here. A deferred one was told to resync, which is
    // how it recovers the snapshot it did not get.
    for (const leg of legs) assert.equal(leg.closed, null);
    assert.deepEqual(await Promise.all(legs.map((leg) => closedBy(leg.socket))), Array(legs.length).fill(null));
    assert.equal(await closedBy(desktop), null);
    // Nothing leaked out of the accounting once the served legs drained.
    await eventually(() => relayInflightBytes() === baseline);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('ingress admission decides read, reserve or wait from the pool state', () => {
  assert.equal(INGRESS_RESERVATION_BYTES, MAX_WS_PAYLOAD_BYTES);
  assert.equal(MAX_INGRESS_BYTES, 2 * MAX_WS_PAYLOAD_BYTES);
  assert.equal(admitIngress({ pending: 1024 }), 'read');
  assert.equal(admitIngress({ pending: 512 * 1024 }), 'reserve');
  assert.equal(
    admitIngress({ pending: 512 * 1024, reserved: MAX_INGRESS_BYTES - INGRESS_RESERVATION_BYTES }),
    'reserve'
  );
  assert.equal(admitIngress({ pending: 512 * 1024, reserved: MAX_INGRESS_BYTES }), 'wait');
  assert.equal(admitIngress({ pending: 64 * 1024 * 1024, holding: true, reserved: MAX_INGRESS_BYTES }), 'read');
});

test('ingress admission bounds arriving frames to the box, not to leg count', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-ingress-'));
  const ceiling = 512 * 1024;
  const relay = await startRelay({
    port: 0,
    dataDir: join(dir, 'data'),
    maxIngressBytes: ceiling,
    ingressReservationBytes: 256 * 1024,
    ingressWindowBytes: 16 * 1024,
  });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const desktop = await openDesktopLeg(relay, deviceId, sockets);
    const payload = 'z'.repeat(1024 * 1024);
    const legCount = 8;
    const arrived = [];
    desktop.on('message', (raw) => {
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.type === 'frame') arrived.push(value.data);
    });
    const origin = `http://127.0.0.1:${relay.port}`;
    const phones = [];
    for (let index = 0; index < legCount; index += 1) {
      const registered = relay.store.registerClient(deviceId, `aa${index.toString(16).padStart(6, '0')}`, {});
      const phone = await openWebSocket(`ws://127.0.0.1:${relay.port}/ws?token=${registered.token}`, {
        headers: { Origin: origin },
      });
      sockets.push(phone);
      phones.push(phone);
    }
    // The receiving leg states what it takes, so these frames are bounded by
    // ingress admission alone.
    await declareDesktopLanes(desktop, { maxPayloadBytes: 8 * 1024 * 1024 });
    await delay(100);
    resetRelayIngressStats();
    // Every leg pushes a supported frame at the same moment. Without a gate
    // this is legCount × maxPayload of heap before a single handler runs.
    for (const phone of phones) phone.send(payload);
    await eventually(() => arrived.length >= legCount);
    const stats = relayIngressStats();
    assert.equal(arrived.length, legCount);
    // Byte-for-byte: bounding memory must not cost payload fidelity.
    for (const data of arrived) assert.equal(data, payload);
    assert.ok(stats.peak >= 256 * 1024);
    assert.ok(stats.peak <= ceiling);
    assert.equal(stats.reserved, 0);
    assert.equal(stats.waiting, 0);
    for (const phone of phones) assert.equal(phone.readyState, WebSocket.OPEN);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

/** One masked client -> server WebSocket frame, header and body apart, so a
 *  test can leave it half-delivered the way a phone on a slow uplink does.
 *  `opcode`/`fin` build fragmented messages; `declared` writes a length the
 *  body does not honour, which is what a sender promising bytes it never sends
 *  looks like on the wire. */
const maskedTextFrame = (payload, { opcode = 0x1, fin = true, declared = null } = {}) => {
  const body = Buffer.from(payload, 'utf8');
  const length = declared ?? body.length;
  const first = (fin ? 0x80 : 0x00) | opcode;
  const mask = Buffer.from([0x0a, 0x0b, 0x0c, 0x0d]);
  let header;
  if (length < 126) {
    header = Buffer.from([first, 0x80 | length, ...mask]);
  } else if (length <= 0xffff) {
    header = Buffer.alloc(8);
    header[0] = first;
    header[1] = 0x80 | 126;
    header.writeUInt16BE(length, 2);
    mask.copy(header, 4);
  } else {
    header = Buffer.alloc(14);
    header[0] = first;
    header[1] = 0x80 | 127;
    header.writeBigUInt64BE(BigInt(length), 2);
    mask.copy(header, 10);
  }
  const masked = Buffer.allocUnsafe(body.length);
  for (let index = 0; index < body.length; index += 1) {
    masked[index] = body[index] ^ mask[index % 4];
  }
  return { header, masked };
};

test('a leg parked for ingress admission waits instead of losing its frame', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-ingress-wait-'));
  // One reservation IS the whole pool here, so a second supported frame cannot
  // be admitted until the first lands: the wait path, driven end to end.
  const reservation = 256 * 1024;
  const relay = await startRelay({
    port: 0,
    dataDir: join(dir, 'data'),
    maxIngressBytes: reservation,
    ingressReservationBytes: reservation,
    ingressWindowBytes: 16 * 1024,
  });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const desktop = await openDesktopLeg(relay, deviceId, sockets);
    const arrived = [];
    desktop.on('message', (raw) => {
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.type === 'frame') arrived.push(value.data);
    });
    const origin = `http://127.0.0.1:${relay.port}`;
    const openPhone = async (clientId) => {
      const registered = relay.store.registerClient(deviceId, clientId, {});
      const phone = await openWebSocket(`ws://127.0.0.1:${relay.port}/ws?token=${registered.token}`, {
        headers: { Origin: origin },
      });
      sockets.push(phone);
      return phone;
    };
    const stalled = await openPhone('aa000001');
    const parked = await openPhone('aa000002');
    // The receiving leg states what it takes, so these frames are bounded by
    // ingress admission alone.
    await declareDesktopLanes(desktop, { maxPayloadBytes: 8 * 1024 * 1024 });
    await delay(100);
    resetRelayIngressStats();

    const payload = 'w'.repeat(512 * 1024);
    const { header, masked } = maskedTextFrame(payload);
    // Half a frame, then silence.
    stalled._socket.write(Buffer.concat([header, masked.subarray(0, 64 * 1024)]));
    await eventually(() => relayIngressStats().reserved === reservation);

    // The pool is spoken for, so this leg is PARKED: its bytes stay on its own
    // side of the wire. It is not cut, and its frame is not dropped.
    parked.send(payload);
    await eventually(() => relayIngressStats().waiting === 1);
    assert.equal(arrived.length, 0);
    assert.equal(parked.readyState, WebSocket.OPEN);

    // The stalled frame completes, the parked leg is admitted next, and both
    // payloads arrive whole.
    stalled._socket.write(masked.subarray(64 * 1024));
    await eventually(() => arrived.length >= 2);
    assert.equal(arrived.length, 2);
    for (const data of arrived) assert.equal(data, payload);
    const stats = relayIngressStats();
    assert.ok(stats.deferrals >= 1);
    assert.equal(stats.waiting, 0);
    assert.equal(stats.reserved, 0);
    assert.equal(stalled.readyState, WebSocket.OPEN);
    assert.equal(parked.readyState, WebSocket.OPEN);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('webhook ingress caps bodies that are still arriving, not just landed ones', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-hook-cap-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data'), maxHookPending: 2 });
  const uploads = [];
  const uploadsAtRelay = [];
  const onRequest = ({ request }) => {
    if (request.headers['transfer-encoding'] === 'chunked') uploadsAtRelay.push(request);
  };
  subscribe('http.server.request.start', onRequest);
  let agent = null;
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    agent = await openWebSocket(`ws://127.0.0.1:${relay.port}/hookleg`, {
      headers: { Authorization: basicAuth(deviceId) },
    });
    let forwarded = 0;
    agent.on('message', (raw) => {
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.type === 'http') forwarded += 1;
    });
    const path = `/hook/${deviceId}/webhook/test`;
    const url = `http://127.0.0.1:${relay.port}${path}`;
    const startSlowUpload = () =>
      new Promise((resolve) => {
        const upload = httpRequest({
          hostname: '127.0.0.1',
          port: relay.port,
          path,
          method: 'POST',
          headers: { 'Content-Type': 'application/json', 'Transfer-Encoding': 'chunked' },
        });
        upload.on('error', () => {
          /* torn down by the test */
        });
        upload.on('response', (response) => {
          response.resume();
        });
        upload.write('{"partial":', () => resolve(upload));
      });
    uploads.push(await startSlowUpload());
    uploads.push(await startSlowUpload());
    await eventually(() => uploadsAtRelay.length === 2);

    const probe = await fetch(url, { method: 'POST', body: '{}' });
    assert.equal(probe.status, 503);
    assert.deepEqual(await probe.json(), { error: 'agent busy' });
    // Neither slow body ever ended, so nothing was forwarded: the cap was
    // enforced against requests that are still on the wire.
    assert.equal(forwarded, 0);

    // ...and a caller that hangs up mid-body gives its reservation back.
    const hungUp = Promise.all(
      uploadsAtRelay.map((request) => new Promise((resolve) => request.once('close', resolve)))
    );
    for (const upload of uploads) upload.destroy();
    await hungUp;
    const hangUp = new AbortController();
    const accepted = fetch(url, { method: 'POST', body: '{}', signal: hangUp.signal }).catch(() => null);
    await eventually(() => forwarded >= 1);
    assert.equal(forwarded, 1);
    hangUp.abort();
    await accepted;
  } finally {
    unsubscribe('http.server.request.start', onRequest);
    for (const upload of uploads) {
      try {
        upload.destroy();
      } catch {
        /* already gone */
      }
    }
    try {
      agent?.close();
    } catch {
      /* already closed */
    }
    await relay.close();
  }
});

test('pending claims give each desktop a bounded share of the pool', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-claim-share-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data') });
  let desktop = null;
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    desktop = await openWebSocket(`ws://127.0.0.1:${relay.port}/desktop`, {
      headers: { Authorization: basicAuth(deviceId) },
    });
    const origin = `http://127.0.0.1:${relay.port}`;
    const claim = (index) =>
      fetch(`${origin}/claim`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json', Origin: origin },
        body: JSON.stringify({
          deviceId,
          clientId: 'bbbbbbbb',
          publicKey: String(index).padStart(2, '0').repeat(43),
        }),
      });
    for (let index = 0; index < MAX_PENDING_CLAIMS_PER_DEVICE; index += 1) {
      assert.equal((await claim(index)).status, 202);
    }
    // One desktop (or one caller) filling the whole 64-slot pool would lock
    // every other install out of approval until the entries expire.
    const refused = await claim(90);
    assert.equal(refused.status, 503);
    assert.deepEqual(await refused.json(), { status: 'busy' });
  } finally {
    try {
      desktop?.close();
    } catch {
      /* already closed */
    }
    await relay.close();
  }
});

test('a wrong secret for a KNOWN device id is charged and then refused', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-auth-charge-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data') });
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const attempt = () =>
      new Promise((resolve) => {
        const ws = new WebSocket(`ws://127.0.0.1:${relay.port}/desktop`, {
          headers: { Authorization: basicAuth(deviceId, 'wrong-secret-value') },
        });
        ws.on('open', () => {
          ws.terminate();
          resolve(200);
        });
        ws.on('error', (error) => resolve(Number(/(\d{3})/.exec(error.message)?.[1] || 0)));
      });
    let status = 0;
    let unauthorized = 0;
    for (let index = 0; index < 80 && status !== 429; index += 1) {
      status = await attempt();
      if (status === 401) unauthorized += 1;
    }
    // A registered id must not be a free oracle: every guess is charged like
    // any other unauthenticated attempt, and the bucket runs out.
    assert.equal(status, 429);
    assert.ok(unauthorized > 0);
  } finally {
    await relay.close();
  }
});

test('a leg revocation that cannot persist keeps both the pairing and the phone', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-revoke-leg-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data') });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const registered = relay.store.registerClient(deviceId, 'bbbbbbbb', {});
    const desktop = await openDesktopLeg(relay, deviceId, sockets);
    const phone = await openPhoneSocket(relay, registered.token, sockets);
    const answerOf = (type) =>
      new Promise((resolve) => {
        const onMessage = (raw) => {
          const value = jsonOf(raw);
          if (value === undefined) return;
          if (value.type !== type) return;
          desktop.off('message', onMessage);
          resolve(value);
        };
        desktop.on('message', onMessage);
      });
    writeFileSync(join(dir, 'blocked'), 'not a directory');
    relay.store.path = join(dir, 'blocked', 'devices.json');

    const deviceAnswer = answerOf('device-revoked');
    desktop.send(JSON.stringify({ type: 'revoke-device' }));
    assert.equal((await deviceAnswer).ok, false);

    const clientAnswer = answerOf('client-revoked');
    desktop.send(
      JSON.stringify({
        type: 'revoke-client',
        requestId: 'r1',
        clientId: 'bbbbbbbb',
      })
    );
    assert.equal((await clientAnswer).ok, false);

    await delay(120);
    // Nothing was revoked, so nothing may be reported or closed as revoked.
    assert.equal(relay.store.isKnown(deviceId), true);
    assert.equal(relay.store.clientAccessForToken(registered.token)?.clientId, 'bbbbbbbb');
    assert.equal(phone.readyState, WebSocket.OPEN);
    assert.equal(desktop.readyState, WebSocket.OPEN);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('a proxied media answer is neutralized at the relay origin', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-media-wiring-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data') });
  let desktop = null;
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const registered = relay.store.registerClient(deviceId, 'bbbbbbbb', {});
    desktop = await openWebSocket(`ws://127.0.0.1:${relay.port}/desktop`, {
      headers: { Authorization: basicAuth(deviceId) },
    });
    desktop.on('message', (raw) => {
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.type !== 'media-request') return;
      // A compromised or buggy desktop answering with an active type and its
      // own headers must not get either past this hop.
      desktop.send(
        JSON.stringify({
          type: 'media-head',
          id: value.id,
          status: 200,
          headers: {
            'content-type': 'text/html; charset=utf-8',
            'content-length': 5,
            'set-cookie': 'session=stolen',
            'content-security-policy': 'default-src *',
          },
        })
      );
      desktop.send(
        JSON.stringify({
          type: 'media-chunk',
          id: value.id,
          data: Buffer.from('<h1>x').toString('base64'),
        })
      );
      desktop.send(JSON.stringify({ type: 'media-end', id: value.id }));
    });
    desktop.send(JSON.stringify({ type: 'desktop-lanes', media: true }));
    await handled(desktop);
    const response = await fetch(`http://127.0.0.1:${relay.port}/media/${randomUUID()}?token=${registered.token}`);
    assert.equal(response.status, 200);
    assert.equal(response.headers.get('content-type'), 'application/octet-stream');
    assert.equal(response.headers.get('content-disposition'), 'attachment');
    assert.equal(response.headers.get('x-content-type-options'), 'nosniff');
    assert.equal(response.headers.get('set-cookie'), null);
    assert.match(String(response.headers.get('content-security-policy')), /default-src 'none'/);
    assert.equal(await response.text(), '<h1>x');
  } finally {
    try {
      desktop?.close();
    } catch {
      /* already closed */
    }
    await relay.close();
  }
});

// What a leg that has declared nothing on the CURRENT connection is held to
// (server.mjs UNDECLARED_CAPACITY_BYTES), and the fixed routing header one
// client id costs in the binary envelope.
const UNDECLARED_FLOOR = UNDECLARED_CAPACITY_BYTES;
const ROUTING_HEADER = 42;

/** A phone leg plus the refusals it was sent, for the device fixtures below. */
const openPhoneLeg = async (relay, deviceId, clientId, sockets) => {
  const registered = relay.store.registerClient(deviceId, clientId, {});
  const phone = await openPhoneSocket(relay, registered.token, sockets);
  const refusals = [];
  phone.on('message', (raw) => {
    const value = jsonOf(raw);
    if (value === undefined) return;
    if (value.error === 'frame-too-large') refusals.push(value);
  });
  return { phone, refusals };
};

test('a redialed leg carries nothing it has not declared on that connection', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-redial-capacity-'));
  const relay = await startRelay({
    port: 0,
    dataDir: join(dir, 'data'),
    maxFrameBytes: 1024 * 1024,
  });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const openDesktop = async ({ receives, declares = 0 }) => {
      const ws = await openWebSocket(`ws://127.0.0.1:${relay.port}/desktop`, {
        headers: { Authorization: basicAuth(deviceId) },
        maxPayload: receives,
      });
      sockets.push(ws);
      const arrived = [];
      ws.on('message', (raw, isBinary) => {
        if (isBinary) arrived.push(decodeRelayBinaryFrame(raw).data.length);
      });
      if (declares > 0) {
        ws.send(JSON.stringify({ type: 'desktop-lanes', media: false, maxPayloadBytes: declares }));
      }
      await handled(ws);
      return { ws, arrived };
    };

    // Enforces 64 KiB, claims 128 KiB: a lie, or a build whose declaration
    // drifted from its own receiver.
    const first = await openDesktop({ receives: 64 * 1024, declares: 128 * 1024 });
    let firstClosed = null;
    first.ws.on('close', (code) => {
      firstClosed = code;
    });
    const { phone, refusals } = await openPhoneLeg(relay, deviceId, 'bbbbbbbb', sockets);
    await delay(100);

    // The claim is trusted on the connection that made it, so the frame goes
    // out and the leg dies of its own declaration. No client is accused.
    phone.send(Buffer.alloc(64 * 1024, 1));
    await eventually(() => firstClosed !== null);
    assert.ok(firstClosed !== null);
    assert.deepEqual(refusals, []);

    const second = await openDesktop({ receives: 64 * 1024 });
    phone.send(Buffer.alloc(64 * 1024, 2));
    await eventually(() => refusals.length >= 1);
    await delay(200);
    assert.equal(refusals.length, 1);
    assert.equal(refusals[0].bytes, 64 * 1024);
    assert.equal(refusals[0].limit, UNDECLARED_FLOOR - ROUTING_HEADER);
    assert.deepEqual(second.arrived, []);
    assert.equal(second.ws.readyState, WebSocket.OPEN);
    assert.equal(phone.readyState, WebSocket.OPEN);

    const third = await openDesktop({ receives: 256 * 1024, declares: 256 * 1024 });
    phone.send(Buffer.alloc(64 * 1024, 3));
    await eventually(() => third.arrived.length >= 1);
    assert.deepEqual(third.arrived, [64 * 1024]);
    assert.equal(refusals.length, 1);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('an unrelated 1009 leaves the next leg its full declared capacity', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-unrelated-1009-'));
  const relay = await startRelay({
    port: 0,
    dataDir: join(dir, 'data'),
    maxFrameBytes: 1024 * 1024,
  });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    // Honest all the way through: it takes 128 KiB and says 128 KiB.
    const openDesktop = async () => {
      const ws = await openWebSocket(`ws://127.0.0.1:${relay.port}/desktop`, {
        headers: { Authorization: basicAuth(deviceId) },
        maxPayload: 128 * 1024,
      });
      sockets.push(ws);
      const arrived = [];
      ws.on('message', (raw, isBinary) => {
        if (isBinary) arrived.push(decodeRelayBinaryFrame(raw).data.length);
      });
      ws.send(
        JSON.stringify({
          type: 'desktop-lanes',
          media: false,
          maxPayloadBytes: 128 * 1024,
        })
      );
      await handled(ws);
      return { ws, arrived };
    };
    const first = await openDesktop();
    const { phone, refusals } = await openPhoneLeg(relay, deviceId, 'bbbbbbbb', sockets);

    // A large, entirely successful delivery: well past the conservative floor
    // and well inside what this leg declared.
    phone.send(Buffer.alloc(100 * 1024, 1));
    await eventually(() => first.arrived.length >= 1);
    assert.deepEqual(first.arrived, [100 * 1024]);

    const gone = desktopGone(phone);
    first.ws.close(1009, 'unrelated');
    await gone;
    const second = await openDesktop();
    phone.send(Buffer.alloc(100 * 1024, 2));
    await eventually(() => second.arrived.length >= 1);
    assert.deepEqual(second.arrived, [100 * 1024]);
    assert.deepEqual(refusals, []);
    assert.equal(phone.readyState, WebSocket.OPEN);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('one phone cannot shrink the path of the phone beside it', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-sibling-path-'));
  const relay = await startRelay({
    port: 0,
    dataDir: join(dir, 'data'),
    maxFrameBytes: 1024 * 1024,
  });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    // Takes 100 KiB, claims 128 KiB.
    const openDesktop = async () => {
      const ws = await openWebSocket(`ws://127.0.0.1:${relay.port}/desktop`, {
        headers: { Authorization: basicAuth(deviceId) },
        maxPayload: 100 * 1024,
      });
      sockets.push(ws);
      const arrived = [];
      ws.on('message', (raw, isBinary) => {
        if (isBinary) arrived.push(decodeRelayBinaryFrame(raw).data.length);
      });
      ws.send(
        JSON.stringify({
          type: 'desktop-lanes',
          media: false,
          maxPayloadBytes: 128 * 1024,
        })
      );
      await handled(ws);
      return { ws, arrived };
    };
    const first = await openDesktop();
    let firstClosed = null;
    first.ws.on('close', (code) => {
      firstClosed = code;
    });
    const attacker = await openPhoneLeg(relay, deviceId, 'aa000001', sockets);
    const victim = await openPhoneLeg(relay, deviceId, 'aa000002', sockets);
    await delay(100);

    // One phone sends inside the claim and past the real receiver, and the
    // shared leg dies for it.
    attacker.phone.send(Buffer.alloc(110 * 1024, 1));
    await eventually(() => firstClosed !== null);
    assert.ok(firstClosed !== null);
    assert.deepEqual(attacker.refusals, []);
    assert.deepEqual(victim.refusals, []);

    const second = await openDesktop();
    victim.phone.send(Buffer.alloc(80 * 1024, 2));
    await eventually(() => second.arrived.length >= 1);
    assert.deepEqual(second.arrived, [80 * 1024]);
    assert.deepEqual(victim.refusals, []);

    // ...and the phone that caused the close keeps its own path too: no client
    // was named, so no client was punished.
    attacker.phone.send(Buffer.alloc(60 * 1024, 3));
    await eventually(() => second.arrived.length >= 2);
    assert.deepEqual(second.arrived, [80 * 1024, 60 * 1024]);
    assert.deepEqual(attacker.refusals, []);
    assert.equal(victim.phone.readyState, WebSocket.OPEN);
    assert.equal(attacker.phone.readyState, WebSocket.OPEN);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('a refusal names the client the router itself would have used', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-duplicate-key-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data'), maxFrameBytes: 4096 });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const registered = relay.store.registerClient(deviceId, 'bbbbbbbb', {});
    const desktop = await openDesktopLeg(relay, deviceId, sockets);
    const notices = [];
    const opened = new Promise((resolve) => {
      desktop.on('message', (raw) => {
        const value = jsonOf(raw);
        if (value === undefined) return;
        if (value.type === 'client-open') resolve(value.clientId);
        if (value.type === 'frame-too-large') notices.push(value);
      });
    });
    const phone = await openPhoneSocket(relay, registered.token, sockets);
    const delivered = [];
    phone.on('message', (raw) => delivered.push(String(raw)));
    const clientId = await opened;
    // Two top-level `clientId` keys in one envelope. JSON routing keeps the
    // LAST one, so a scanner that stops at the first names a client this frame
    // was never going to reach — and the desktop fails somebody else's call.
    const decoy = randomUUID();
    const hostile = `{"type":"frame","clientId":"${decoy}","clientId":"${clientId}","data":"${'y'.repeat(8192)}"}`;
    assert.equal(JSON.parse(hostile).clientId, clientId);

    desktop.send(hostile);
    await eventually(() => notices.length >= 1);
    assert.equal(notices.length, 1);
    // The notice and the parser agree, byte for byte.
    assert.equal(notices[0].clientId, JSON.parse(hostile).clientId);
    assert.notEqual(notices[0].clientId, decoy);
    assert.equal(notices[0].bytes, Buffer.byteLength(hostile));
    assert.equal(notices[0].limit, 4096);

    // The same envelope, small enough to deliver, routes to that very client:
    // scanner and router are one answer, not two.
    const deliverable = `{"type":"frame","clientId":"${decoy}","clientId":"${clientId}","data":"ok"}`;
    desktop.send(deliverable);
    await eventually(() => delivered.length >= 1);
    assert.deepEqual(delivered, ['ok']);
    assert.equal(notices.length, 1);
    assert.equal(desktop.readyState, WebSocket.OPEN);
    assert.equal(phone.readyState, WebSocket.OPEN);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('a nonsense configured capacity is normalised once, and published equals enforced', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-clamp-bypass-'));
  const relay = await startRelay({
    port: 0,
    dataDir: join(dir, 'data'),
    maxFrameBytes: 1024 * 1024,
    // A stale unit file, an unparsed env var: nonsense that must be normalised
    // where it ENTERS the relay, so no later path can read the raw value.
    uplinkCapacityBytes: Number.NaN,
  });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    // The capabilities frame can share a read with the handshake response, so
    // the listener goes on before the socket opens.
    const desktop = new WebSocket(`ws://127.0.0.1:${relay.port}/desktop`, {
      headers: { Authorization: basicAuth(deviceId) },
      maxPayload: 128 * 1024,
    });
    sockets.push(desktop);
    const capabilities = [];
    const arrived = [];
    desktop.on('message', (raw, isBinary) => {
      if (isBinary) {
        arrived.push(decodeRelayBinaryFrame(raw).data.length);
        return;
      }
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.type === 'relay-capabilities') capabilities.push(value);
    });
    await new Promise((resolve, reject) => {
      desktop.once('open', resolve);
      desktop.once('error', reject);
    });
    desktop.send(
      JSON.stringify({
        type: 'desktop-lanes',
        media: false,
        maxPayloadBytes: 128 * 1024,
      })
    );
    await handled(desktop);
    const published = capabilities.at(-1);
    // Every published number is a real number: nonsense normalised at ingest
    // cannot reach the wire, and cannot reach the enforcement path either.
    assert.equal(published.uplinkCapacityBytes, 128 * 1024);
    assert.equal(published.uplinkBinaryCeilingBytes, 128 * 1024 - ROUTING_HEADER);
    assert.equal(Number.isFinite(published.uplinkTextCeilingBytes), true);

    const { phone, refusals } = await openPhoneLeg(relay, deviceId, 'bbbbbbbb', sockets);
    await delay(100);
    // A frame at exactly the published ceiling is carried...
    phone.send(Buffer.alloc(published.uplinkBinaryCeilingBytes, 7));
    await eventually(() => arrived.length >= 1);
    assert.deepEqual(arrived, [published.uplinkBinaryCeilingBytes]);
    assert.deepEqual(refusals, []);

    // ...and one byte more is refused at that same number, never at a limit the
    // client cannot even read.
    phone.send(Buffer.alloc(published.uplinkBinaryCeilingBytes + 1, 8));
    await eventually(() => refusals.length >= 1);
    await delay(150);
    assert.equal(refusals.length, 1);
    assert.equal(refusals[0].limit, published.uplinkBinaryCeilingBytes);
    assert.equal(arrived.length, 1);
    assert.equal(desktop.readyState, WebSocket.OPEN);
    assert.equal(phone.readyState, WebSocket.OPEN);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('an enveloped uplink message measures the same fragmented or whole', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-wire-bytes-'));
  const relay = await startRelay({
    port: 0,
    dataDir: join(dir, 'data'),
    maxFrameBytes: 1024 * 1024,
  });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const desktop = await openWebSocket(`ws://127.0.0.1:${relay.port}/desktop`, {
      headers: { Authorization: basicAuth(deviceId) },
      maxPayload: 128 * 1024,
    });
    sockets.push(desktop);
    const wire = [];
    desktop.on('message', (raw, isBinary) => {
      if (isBinary) {
        wire.push({ form: 'binary', bytes: raw.length });
        return;
      }
      const value = jsonOf(raw);
      if (value === undefined) return;
      if (value.type === 'frame') wire.push({ form: 'json', bytes: raw.length });
    });
    await declareDesktopLanes(desktop, { maxPayloadBytes: 128 * 1024 });
    const { phone, refusals } = await openPhoneLeg(relay, deviceId, 'bbbbbbbb', sockets);
    await delay(100);

    const payload = 'y'.repeat(5000);
    phone.send(payload);
    await eventually(() => wire.length >= 1);
    assert.deepEqual(wire, [{ form: 'json', bytes: 5076 }]);

    const textHead = maskedTextFrame(payload.slice(0, 2500), { fin: false });
    const textTail = maskedTextFrame(payload.slice(2500), { opcode: 0x0, fin: true });
    phone._socket.write(Buffer.concat([textHead.header, textHead.masked, textTail.header, textTail.masked]));
    await eventually(() => wire.length >= 2);
    assert.deepEqual(wire[1], { form: 'json', bytes: 5076 });

    phone.send(Buffer.from(payload, 'utf8'));
    await eventually(() => wire.length >= 3);
    assert.deepEqual(wire[2], { form: 'binary', bytes: 5042 });

    const binaryHead = maskedTextFrame(payload.slice(0, 2500), { opcode: 0x2, fin: false });
    const binaryTail = maskedTextFrame(payload.slice(2500), { opcode: 0x0, fin: true });
    phone._socket.write(Buffer.concat([binaryHead.header, binaryHead.masked, binaryTail.header, binaryTail.masked]));
    await eventually(() => wire.length >= 4);
    assert.deepEqual(wire[3], { form: 'binary', bytes: 5042 });
    assert.deepEqual(refusals, []);
    assert.equal(desktop.readyState, WebSocket.OPEN);
    assert.equal(phone.readyState, WebSocket.OPEN);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('no padding length lets a decoy id outrank the id that routes', async () => {
  const dir = tempDir(join(tmpdir(), 'mixdog-relay-decoy-padding-'));
  const relay = await startRelay({ port: 0, dataDir: join(dir, 'data'), maxFrameBytes: 4096 });
  const sockets = [];
  try {
    const deviceId = randomUUID();
    relay.store.authenticate(deviceId, '0123456789abcdef');
    const registered = relay.store.registerClient(deviceId, 'bbbbbbbb', {});
    const desktop = await openDesktopLeg(relay, deviceId, sockets);
    const notices = [];
    const opened = new Promise((resolve) => {
      desktop.on('message', (raw) => {
        const value = jsonOf(raw);
        if (value === undefined) return;
        if (value.type === 'client-open') resolve(value.clientId);
        if (value.type === 'frame-too-large') notices.push(value);
      });
    });
    const phone = await openPhoneSocket(relay, registered.token, sockets);
    let delivered = 0;
    phone.on('message', () => {
      delivered += 1;
    });
    const clientId = await opened;
    const decoy = randomUUID();
    const nextNotice = async () => {
      const wanted = notices.length + 1;
      await eventually(() => notices.length >= wanted);
      assert.equal(notices.length, wanted);
      return notices[wanted - 1];
    };

    for (const padding of [0, 600, 4 * 1024, 64 * 1024, 512 * 1024]) {
      const frame =
        `{"type":"frame","clientId":"${decoy}","pad":"${'p'.repeat(padding)}",` +
        `"clientId":"${clientId}","data":"${'y'.repeat(8192)}"}`;
      desktop.send(frame);
      const notice = await nextNotice();
      // Present ⇒ authoritative: the named id IS the parser's id.
      assert.equal(notice.clientId, JSON.parse(frame).clientId);
      assert.equal(notice.clientId, clientId);
      assert.notEqual(notice.clientId, decoy);
      assert.equal(notice.bytes, Buffer.byteLength(frame));
      assert.equal(notice.limit, 4096);
    }

    // The same holds when the authoritative key sits behind the payload itself,
    // which no bounded prefix could ever contain.
    const trailing = `{"type":"frame","data":"${'y'.repeat(256 * 1024)}","clientId":"${clientId}"}`;
    desktop.send(trailing);
    assert.equal((await nextNotice()).clientId, JSON.parse(trailing).clientId);

    // A last key the relay could never route with names nobody — never the key
    // that lost. The parser would hand this frame to no client either.
    const unroutable = `{"type":"frame","clientId":"${clientId}","clientId":42,` + `"data":"${'y'.repeat(8192)}"}`;
    assert.equal(JSON.parse(unroutable).clientId, 42);
    desktop.send(unroutable);
    assert.equal((await nextNotice()).clientId, undefined);

    const badEscape = `{"type":"frame","pad":"\\q","clientId":"${clientId}",` + `"data":"${'y'.repeat(8192)}"}`;
    assert.throws(() => JSON.parse(badEscape));
    desktop.send(badEscape);
    assert.equal((await nextNotice()).clientId, undefined);

    // Same for a `\u` the parser would refuse: four hex digits or nothing.
    const shortUnicode = `{"type":"frame","pad":"\\u01","clientId":"${clientId}",` + `"data":"${'y'.repeat(8192)}"}`;
    assert.throws(() => JSON.parse(shortUnicode));
    desktop.send(shortUnicode);
    assert.equal((await nextNotice()).clientId, undefined);

    // A legal escape is still walked through, so this rule costs nothing that
    // the parser itself would have accepted.
    const legalEscape =
      `{"type":"frame","pad":"\\u0041\\n\\"","clientId":"${clientId}",` + `"data":"${'y'.repeat(8192)}"}`;
    assert.equal(JSON.parse(legalEscape).clientId, clientId);
    desktop.send(legalEscape);
    assert.equal((await nextNotice()).clientId, clientId);

    // And a frame that is not one whole JSON object is delivered by the router
    // to nobody, so it is attributed to nobody: unresolved evidence never
    // promotes the id that happens to be readable.
    const truncated = `{"type":"frame","clientId":"${clientId}","data":"${'y'.repeat(8192)}`;
    assert.throws(() => JSON.parse(truncated));
    desktop.send(truncated);
    assert.equal((await nextNotice()).clientId, undefined);

    // Nothing oversize reached the phone and neither leg was dropped for any of
    // it: attribution is a property of the notice, not of the connection.
    assert.equal(delivered, 0);
    assert.equal(desktop.readyState, WebSocket.OPEN);
    assert.equal(phone.readyState, WebSocket.OPEN);
  } finally {
    terminateAll(sockets);
    await relay.close();
  }
});

test('attribution costs one pass over the frame, whatever shape it is', () => {
  const size = 8 * 1024 * 1024;
  const clientId = randomUUID();
  const decoy = randomUUID();
  // One pass over 8 MiB is tens of milliseconds; the bound is loose enough for
  // a busy CI box and still two orders of magnitude below the stall. This thread's
  // processor time, so the turns other processes took do not count.
  const bound = 400;
  const repeatTo = (unit, total) => unit.repeat(Math.max(1, Math.floor(total / unit.length)));
  const shapes = [
    // One enormous string value: the shape a real oversize frame has.
    ['payload-string', `{"type":"frame","clientId":"${clientId}","data":"${repeatTo('y', size)}"}`],
    // One enormous number: no quotes at all, so the walk never leaves the
    // token-skipping loop.
    ['numeric-token', `{"type":"frame","clientId":"${clientId}","n":${repeatTo('9', size)}}`],
    // Millions of short keys — the crafted shape. Each one is exactly the
    // length of the routing key, so every key takes the comparison path too.
    [
      'many-eight-byte-keys',
      `{"clientId":"${decoy}",${repeatTo('"kkkkkkkk":1,', size)}` + `"clientId":"${clientId}","data":"x"}`,
    ],
    // Millions of routing keys: the id-validation path, every key of it.
    [
      'many-client-ids',
      `{"type":"frame",${repeatTo(`"clientId":"${decoy}",`, size)}` + `"clientId":"${clientId}","data":"x"}`,
    ],
  ];
  const busyMs = () => {
    const { user, system } = process.threadCpuUsage();
    return (user + system) / 1000;
  };
  const measure = (shape, frame) => {
    const started = busyMs();
    const named = routedClientId(frame);
    const elapsed = busyMs() - started;
    console.log(`# ${shape}: ${frame.length} bytes, ${elapsed.toFixed(1)} ms -> ${named}`);
    // Bounded work, and still the routing id: cheapness is not bought with a
    // budget that would answer with whichever id it managed to reach.
    assert.equal(named, clientId, `${shape} named the wrong client`);
    assert.notEqual(named, decoy);
    return elapsed;
  };
  for (const [shape, text] of shapes) {
    const frame = Buffer.from(text, 'latin1');
    assert.ok(frame.length >= size, `${shape} is not a full-size frame`);
    const elapsed = measure(shape, frame);
    assert.ok(elapsed < bound, `${shape} took ${elapsed.toFixed(1)} ms (bound ${bound} ms)`);
  }

  // The same crafted shape at the LARGEST frame this relay will accept. One
  // pass costs what the frame weighs, so the answer arrives in the same
  // millisecond range scaled by size — a quadratic walk would land in minutes.
  const chunk = Buffer.from(repeatTo('"kkkkkkkk":1,', size), 'latin1');
  const head = Buffer.from(`{"clientId":"${decoy}",`, 'latin1');
  const tail = Buffer.from(`"clientId":"${clientId}","data":"x"}`, 'latin1');
  const copies = Math.ceil((MAX_WS_PAYLOAD_BYTES - head.length - tail.length) / chunk.length);
  const largest = Buffer.concat([head, ...Array.from({ length: copies }, () => chunk), tail]);
  assert.ok(largest.length >= MAX_WS_PAYLOAD_BYTES);
  const largestElapsed = measure('many-eight-byte-keys@max', largest);
  assert.ok(largestElapsed < 1500, `max-size frame took ${largestElapsed.toFixed(1)} ms`);
  // ...and the cost tracks SIZE rather than shape: this frame is ~8.5x the one
  // above, so anything near that ratio is one pass, and nothing near its square
  // could hide in it. The smaller frame's cost is averaged over as many bytes:
  // a system that counts processor time in 16 ms ticks cannot time it once.
  const smaller = Buffer.from(shapes.find(([shape]) => shape === 'many-eight-byte-keys')[1], 'latin1');
  const smallerStarted = busyMs();
  for (let index = 0; index < copies; index += 1) routedClientId(smaller);
  const growth = largestElapsed / Math.max(1, (busyMs() - smallerStarted) / copies);
  assert.ok(growth < 20, `cost grew ${growth.toFixed(1)}x for 8.5x the bytes`);
});
