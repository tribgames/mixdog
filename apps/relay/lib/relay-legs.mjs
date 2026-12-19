// Desktop and phone WebSocket legs: envelope routing, claim/revoke control
// frames, media-proxy frames, and per-leg oversize/ingress policy.
import { randomUUID } from 'node:crypto';

import { decodeRelayBinaryFrame, encodeRelayBinaryFrame } from './relay-binary-frame.mjs';
import { DESKTOP_HANDSHAKE_STALLED_CLOSE, DESKTOP_OFFLINE_CLOSE } from './relay-close-codes.mjs';
import { failMediaPending, forwardMediaFrame } from './relay-media-proxy.mjs';
import { cleanName } from './pair-codes.mjs';
import { APPROVED_CLAIM_RETAIN_MS, EXPIRED_CLAIM_RETAIN_MS } from './relay-pairing.mjs';
import {
  bindNativeToken,
  dropNativeBindings,
  nativePushPlatforms,
  sendNativePush,
  unbindNativeToken,
} from './native-push-legs.mjs';
import { requestIceServers } from './ice-legs.mjs';
import { markWebPushReady, sendWebPushFromDesktop, webPushSubscriptionsFrame } from './web-push-legs.mjs';
import {
  MAX_FRAME_BYTES,
  MAX_INFLIGHT_BYTES,
  UNDECLARED_CAPACITY_BYTES,
  declareUplinkLeg,
  guarded,
  noteIngressDelivery,
  rejectOversizeFrame,
  relayCapabilities,
  releaseIngressLeg,
  releaseLeg,
  resetPhoneUplink,
  sendToPhone,
  sendUplink,
  signalDesktopOversize,
  signalPhoneDesktopGone,
  signalPhoneOversize,
  trackLegIngress,
  uplinkCeilings,
} from './relay-transport.mjs';

function closeQuietly(socket, code, reason) {
  try {
    socket.close(code, reason);
  } catch {
    /* already gone */
  }
}

export { DESKTOP_HANDSHAKE_STALLED_CLOSE, DESKTOP_OFFLINE_CLOSE };

/** How long phones stay parked at the relay while their PC is offline before
 *  being closed 4002 and the entry dropped. */
export const OFFLINE_GRACE_MS = 45_000;

/** Both ends give the encrypted handshake 10s (the phone's HANDSHAKE_DEADLINE_MS
 *  once connected or challenged, and the desktop's E2EE_HANDSHAKE_TIMEOUT_MS). A
 *  missed turn costs the desktop at most DESKTOP_HANDSHAKE_STALL_MS +
 *  DESKTOP_LIVENESS_PROBE_MS = 6s of that budget before its leg is closed; the
 *  remaining 4s leave room for an immediate redial even for older phones that
 *  keep the 10s timer across desktop-gone. */
export const DESKTOP_HANDSHAKE_STALL_MS = 4_000;
/** How long a desktop leg that went silent during a missed turn gets to answer
 *  a ping before it is judged dead. */
export const DESKTOP_LIVENESS_PROBE_MS = 2_000;
/** The handshake timing of a desktop entry no desktop leg configured. */
const DEFAULT_HANDSHAKE_TIMING = Object.freeze({
  stallMs: DESKTOP_HANDSHAKE_STALL_MS,
  probeMs: DESKTOP_LIVENESS_PROBE_MS,
});

/** A phone the relay still routes a handshake for: open, attached, and not
 *  being rejected or closed. */
function phoneLive(phone) {
  return phone.attached !== false && !phone.closing && phone.readyState === phone.OPEN;
}

/** Anything the desktop leg says — a frame for any phone, a control frame or
 *  a pong — proves the shared leg is read and answered. */
function markDesktopHeard(socket) {
  socket.heardAt = performance.now();
}

function awaitDesktopTurn(entry, phone, turn) {
  clearTimeout(phone.handshakeTimer);
  phone.handshakeTimer = null;
  if (!phoneLive(phone)) {
    phone.handshakeTurn = null;
    return;
  }
  phone.handshakeTurn = turn;
  const { stallMs, probeMs } = entry.handshake ?? DEFAULT_HANDSHAKE_TIMING;
  const desktop = entry.socket;
  const stillOwed = () => phone.handshakeTurn === turn && entry.socket === desktop && phoneLive(phone);
  // After `ms`, a turn still owed is let go when the leg spoke since `since`;
  // otherwise `silent` runs.
  const check = (ms, since, heard, silent) => {
    phone.handshakeTimer = setTimeout(() => {
      phone.handshakeTimer = null;
      if (!stillOwed()) return;
      if ((desktop.heardAt ?? 0) > since) {
        console.log(`[relay] slow phone handshake turn=${turn}; ${heard}, leaving the leg up`);
        endHandshakeWatch(phone);
        return;
      }
      silent();
    }, ms);
    phone.handshakeTimer.unref?.();
  };
  check(stallMs, performance.now(), 'desktop leg is live', () => {
    const probedAt = performance.now();
    try {
      desktop.ping();
    } catch {
      /* surfaced as close */
    }
    check(probeMs, probedAt, 'desktop leg answered its probe', () => {
      console.log(`[relay] desktop leg missed a phone handshake turn=${turn} and its probe; closing it`);
      closeQuietly(desktop, DESKTOP_HANDSHAKE_STALLED_CLOSE, 'desktop leg unresponsive');
    });
  });
}

function endHandshakeWatch(phone) {
  clearTimeout(phone.handshakeTimer);
  phone.handshakeTimer = null;
  phone.handshakeTurn = null;
}

/** The desktop routed a frame to this phone: its turn is taken. */
function noteDesktopTurn(phone) {
  if (phone.handshakeTurn === 'challenge') {
    clearTimeout(phone.handshakeTimer);
    phone.handshakeTimer = null;
    phone.handshakeTurn = 'hello';
  } else if (phone.handshakeTurn === 'ready') {
    endHandshakeWatch(phone);
  }
}

/** Announce a phone to the current desktop leg and start owing it a challenge.
 *  A phone being rejected or closed, or whose PC is currently offline, is not
 *  announced until a live desktop leg is attached. */
function announcePhone(entry, sendJson, clientId, phone) {
  if (!phoneLive(phone)) return;
  if (!entry.socket || entry.socket.readyState !== entry.socket.OPEN) {
    signalPhoneDesktopGone(phone);
    return;
  }
  sendJson(entry.socket, clientOpenEnvelope(clientId, phone.browserClientId));
  awaitDesktopTurn(entry, phone, 'challenge');
}

function revokeDevice(leg) {
  const { store, deviceId, socket, entry, sendJson } = leg;
  const removed = store.revoke(deviceId);
  if (!removed) {
    // Unknown device, or the removal could not be persisted. Report the
    // failure and keep the leg: closing it as revoked would tell the user
    // the credential is gone while it still authenticates after a restart.
    sendJson(socket, { type: 'device-revoked', ok: false });
    return;
  }
  dropNativeBindings(leg.nativeBindings, deviceId);
  leg.webPush?.registry.dropClient(deviceId);
  leg.revoked = true;
  for (const phone of entry.clients.values()) closeQuietly(phone, 4003, 'pairing revoked');
  const finish = () => closeQuietly(socket, 4003, 'device revoked');
  try {
    socket.send(JSON.stringify({ type: 'device-revoked', ok: true }), finish);
  } catch {
    finish();
  }
}

function setClientToken({ store, deviceId }, message) {
  if (typeof message.token === 'string' && message.token.length >= 16) store.setClientToken(deviceId, message.token);
}

// The approval itself. Only the desktop the claim named may answer it, and
// only then does a credential exist for that container.
function approveClaim({ store, deviceId, claims }, message) {
  if (typeof message.claimId !== 'string') return;
  const claim = claims?.get(message.claimId);
  if (!claim || claim.deviceId !== deviceId || claim.status !== 'pending') return;
  if (claim.expiresAt <= Date.now()) {
    // Not deleted: a poll must still read `expired`, which only `unknown` differs from.
    claim.status = 'expired';
    claim.expiresAt = Date.now() + EXPIRED_CLAIM_RETAIN_MS;
    return;
  }
  const registered = store.registerClient(deviceId, claim.clientId, claim.profile);
  if (!registered) {
    claim.status = 'denied';
    return;
  }
  claim.token = registered.token;
  claim.sealed = message.sealed ?? null;
  claim.status = 'approved';
  // From here the claim only lives to be re-read by a poller whose answer was lost.
  claim.expiresAt = Date.now() + APPROVED_CLAIM_RETAIN_MS;
}

function denyClaim({ deviceId, claims }, message) {
  if (typeof message.claimId !== 'string') return;
  const claim = claims?.get(message.claimId);
  if (claim && claim.deviceId === deviceId) claim.status = 'denied';
}

function listClients({ store, deviceId, socket, entry, sendJson }, message) {
  if (typeof message.requestId !== 'string') return;
  const online = new Set([...entry.clients.values()].map((phone) => phone.browserClientId).filter(Boolean));
  sendJson(socket, {
    type: 'clients-list',
    requestId: message.requestId,
    clients: store.listClients(deviceId, online),
  });
}

function revokeClient({ store, deviceId, socket, entry, sendJson, nativeBindings, webPush }, message) {
  if (typeof message.requestId !== 'string' || typeof message.clientId !== 'string') return;
  const removed = store.revokeClient(deviceId, message.clientId);
  // Only a credential that is actually gone closes its browser: a failed
  // persist leaves the pairing valid, and closing it as revoked would tell
  // the user something the store did not do.
  if (removed) {
    dropNativeBindings(nativeBindings, deviceId, message.clientId);
    // Only THIS PC's association with that browser goes; its other PCs keep
    // delivering to the same subscription.
    if (webPush?.registry.dropClient(deviceId, message.clientId)) webPush.publish(deviceId);
    for (const phone of entry.clients.values()) {
      if (phone.browserClientId === message.clientId) closeQuietly(phone, 4003, 'pairing revoked');
    }
  }
  sendJson(socket, {
    type: 'client-revoked',
    requestId: message.requestId,
    ok: removed,
  });
}

// Capability announcement, sent before the leg does anything else. It is
// ONE bit per lane, not a version number: the relay never branches on a
// desktop version, it only answers "this host serves media" or not.
function declareLanes({ socket, entry, publishCapabilities }, message) {
  entry.mediaLane = message.media === true;
  // Pairing v2 (6-digit codes, direct browser connect). Declared per leg like
  // every other lane: an older desktop never says it, so it stays false.
  entry.pairV2 = message.pairV2 === 1;
  declareUplinkLeg(socket.uplinkLeg, message.maxPayloadBytes, message.textFrames === 1);
  // Answer the declaration on the connection it was made on: the leg now
  // knows which envelope its text will actually travel in, and the ceilings
  // that go with it.
  publishCapabilities();
}

// The desktop's build, reported once per leg. It only selects which renderer
// release the relay serves this device's phones; an old desktop never sends it.
function reportVersion({ store, deviceId }, message) {
  store.recordDesktopVersion(deviceId, message);
}

// The main PC publishes its current 6-digit code (only while Settings →
// Connection is open) and withdraws it when that screen closes. The code is
// never logged; the answer says only whether the relay accepted it.
function requestPairCode({ pairCodes, deviceId, socket, sendJson }, message) {
  if (!pairCodes) return;
  const result = pairCodes.issue(deviceId, message.lease, message.name);
  const lease = typeof message.lease === 'string' ? message.lease.slice(0, 64) : '';
  sendJson(
    socket,
    result.status === 'ok'
      ? { type: 'pair-code-issued', lease, ok: true, code: result.code, expiresInMs: result.ttlMs }
      : { type: 'pair-code-issued', lease, ok: false }
  );
}

// The desktop's own name for itself, shown in the PC switcher of the remote
// UI. A label only; it is never an identifier.
function reportName({ entry }, message) {
  entry.hostName = cleanName(message.name);
}

function clearPairCode({ pairCodes, deviceId }) {
  pairCodes?.clear(deviceId);
}

// Direct-transport carrier messages (docs/remote-transport.md §3) start with
// `MXT\x01`, in clear, ahead of the encrypted box: the relay recognises them by
// those four bytes and decrypts nothing. They are binary relay frames only, so
// a text `frame` can never be one.
const TRANSPORT_MAGIC = Buffer.from([0x4d, 0x58, 0x54, 0x01]);

/** Whether `data` is a transport carrier message. */
export function isTransportFrame(data) {
  return (
    typeof data !== 'string' && data.length >= TRANSPORT_MAGIC.length && TRANSPORT_MAGIC.equals(data.subarray(0, 4))
  );
}

function deliverToPhone(phone, data, droppable) {
  return sendToPhone(phone, data, droppable && !isTransportFrame(data));
}

function forwardFrame({ entry }, message) {
  if (typeof message.data !== 'string') return;
  const phone = entry.clients.get(String(message.clientId || ''));
  if (!phone) return;
  noteDesktopTurn(phone);
  deliverToPhone(phone, message.data, message.droppable === true);
}

function closeClient({ entry }, message) {
  const phone = entry.clients.get(String(message.clientId || ''));
  if (!phone) return;
  // The PC answered this phone — with a rejection. Its handshake is over the
  // moment the rejection starts, whether or not the phone ever acknowledges
  // the close: nothing here may hold the PC to a turn for it.
  phone.closing = true;
  endHandshakeWatch(phone);
  closeQuietly(phone, 4004, String(message.reason || 'desktop rejected client').slice(0, 120));
}

function broadcastFrame({ entry }, message) {
  if (typeof message.data !== 'string') return;
  // A full snapshot (phone join, resync answer) IS the recovery frame:
  // dropping it for a busy leg would leave nothing to recover with.
  const droppable = message.critical !== true;
  for (const phone of entry.clients.values()) {
    sendToPhone(phone, message.data, droppable, 'defer');
  }
}

// Desktop-leg control frames by message.type. Each handler validates its own
// shape; a malformed frame of a known type is ignored like an unknown one.
const DESKTOP_FRAME_HANDLERS = new Map([
  ['revoke-device', revokeDevice],
  ['set-client-token', setClientToken],
  ['claim-approve', approveClaim],
  ['claim-deny', denyClaim],
  ['list-clients', listClients],
  ['revoke-client', revokeClient],
  ['desktop-lanes', declareLanes],
  ['desktop-version', reportVersion],
  ['pair-code-request', requestPairCode],
  ['pair-code-clear', clearPairCode],
  ['desktop-name', reportName],
  ['native-push-bind', bindNativeToken],
  ['native-push-unbind', unbindNativeToken],
  ['native-push', sendNativePush],
  ['webpush-send', sendWebPushFromDesktop],
  ['webpush-ready', markWebPushReady],
  ['ice-servers-request', requestIceServers],
  ['frame', forwardFrame],
  ['close-client', closeClient],
  ['broadcast', broadcastFrame],
]);

export function scheduleOfflineGrace(
  liveDesktops,
  deviceId,
  entry,
  { socket = null, nativeBindings = null, offlineGraceMs = OFFLINE_GRACE_MS } = {}
) {
  if (entry.offlineTimer) clearTimeout(entry.offlineTimer);
  entry.offlineTimer = setTimeout(() => {
    entry.offlineTimer = null;
    const current = liveDesktops.get(deviceId);
    if (current !== entry || current.socket !== socket) return;
    for (const phone of entry.clients.values()) closeQuietly(phone, DESKTOP_OFFLINE_CLOSE, 'desktop offline');
    liveDesktops.delete(deviceId);
    if (nativeBindings) dropNativeBindings(nativeBindings, deviceId);
  }, offlineGraceMs);
  entry.offlineTimer.unref?.();
}

function releaseDesktopLeg(liveDesktops, deviceId, entry, socket, nativeBindings, offlineGraceMs = OFFLINE_GRACE_MS) {
  releaseLeg(socket);
  releaseIngressLeg(socket);
  if (liveDesktops.get(deviceId)?.socket !== socket) return;
  failMediaPending(entry);
  // Parked phones keep answering their own pings, so without a word from here
  // they look connected while every call goes nowhere.
  for (const phone of entry.clients.values()) {
    resetPhoneUplink(phone);
    signalPhoneDesktopGone(phone);
  }
  // Keep browser legs parked at the relay during transient desktop/VPS
  // outages. New RPCs cannot reach a closed desktop socket, but the next
  // desktop leg rekeys and resumes all existing clients in place.
  scheduleOfflineGrace(liveDesktops, deviceId, entry, { socket, nativeBindings, offlineGraceMs });
}

function createCapabilityPublisher(socket, sendJson, maxFrameBytes, { nativePush, webPush, ice }) {
  return () => {
    const leg = socket.uplinkLeg;
    const frame = relayCapabilities(
      leg,
      maxFrameBytes,
      nativePushPlatforms({ nativePush }),
      Boolean(webPush),
      Boolean(ice)
    );
    const encoded = JSON.stringify(frame);
    if (encoded === leg.published) return;
    leg.published = encoded;
    sendJson(socket, frame);
  };
}

export function runDesktopLeg(context, deviceId, socket) {
  const {
    store,
    sendJson,
    attachDesktop,
    liveDesktops,
    claims,
    pairCodes = null,
    maxFrameBytes = MAX_FRAME_BYTES,
    ingress,
    rawSocket = null,
    nativePush = null,
    nativeBindings = null,
    nativeLimiter = null,
    webPush = null,
    ice = null,
    handshakeStallMs = DESKTOP_HANDSHAKE_STALL_MS,
    livenessProbeMs = DESKTOP_LIVENESS_PROBE_MS,
    offlineGraceMs = OFFLINE_GRACE_MS,
  } = context;
  const entry = attachDesktop(deviceId, socket);
  entry.deviceId = deviceId;
  entry.handshake = { stallMs: handshakeStallMs, probeMs: livenessProbeMs };
  const legOpenedAt = Date.now();
  socket.sweepTarget = `role=desktop device=${String(deviceId).slice(0, 8)}`;
  socket.isAlive = true;
  socket.heardAt = 0;
  console.log(
    `[relay] desktop leg opened device=${String(deviceId).slice(0, 8)}` +
      ` superseded=${Boolean(entry.supersededPrevious)} phones=${entry.clients.size}`
  );
  socket.on('pong', () => {
    socket.isAlive = true;
    markDesktopHeard(socket);
  });
  socket.on('error', () => {
    /* surfaced as close */
  });
  socket.oversizeSignal = (bytes, limit, raw, binary) => signalDesktopOversize(socket, bytes, limit, raw, binary);
  trackLegIngress(socket, rawSocket, { ...ingress, limit: maxFrameBytes });
  const publishCapabilities = createCapabilityPublisher(socket, sendJson, maxFrameBytes, {
    nativePush,
    webPush,
    ice,
  });
  publishCapabilities();
  if (webPush) sendJson(socket, webPushSubscriptionsFrame(webPush, store, deviceId));
  const leg = {
    socket,
    entry,
    deviceId,
    store,
    sendJson,
    claims,
    pairCodes,
    publishCapabilities,
    nativePush,
    nativeBindings,
    nativeLimiter,
    webPush,
    ice,
    offlineGraceMs,
    legOpenedAt,
    revoked: false,
  };
  // Existing browser legs survive a transient desktop redial. Replaying
  // client-open makes the replacement desktop build fresh E2EE channels for
  // those same sockets without waiting for backgrounded tabs to reconnect.
  for (const [clientId, phone] of entry.clients) {
    resetPhoneUplink(phone);
    announcePhone(entry, sendJson, clientId, phone);
  }
  listenDesktopFrames(leg, liveDesktops, maxFrameBytes);
}

function listenDesktopFrames(leg, liveDesktops, maxFrameBytes) {
  const { socket, entry, deviceId, pairCodes, offlineGraceMs, legOpenedAt } = leg;
  socket.on(
    'message',
    guarded('desktop frame', (raw, isBinary) => handleDesktopFrame(leg, liveDesktops, maxFrameBytes, raw, isBinary))
  );
  socket.on('close', (code, reason) => {
    // A closed live leg's code dies with it; a superseded leg must not clear
    // the code its replacement just requested.
    const current = liveDesktops.get(deviceId);
    const live = current?.socket === socket;
    const superseded = Boolean(current?.socket && current.socket !== socket);
    const phones = live ? entry.clients.size : 0;
    console.log(
      `[relay] desktop leg closed device=${String(deviceId).slice(0, 8)}` +
        ` code=${code ?? 1006} reason=${String(reason || '').slice(0, 60)}` +
        ` lived=${Date.now() - legOpenedAt}ms phones=${phones} superseded=${superseded}`
    );
    if (live) pairCodes?.clear(deviceId);
    releaseDesktopLeg(liveDesktops, deviceId, entry, socket, leg.nativeBindings, offlineGraceMs);
  });
}

// One frame from the desktop. Bookkeeping first: a message that is not acted
// on still has to give its ingress reservation back.
function handleDesktopFrame(leg, liveDesktops, maxFrameBytes, raw, isBinary) {
  const { socket, entry, deviceId } = leg;
  const announced = noteIngressDelivery(socket);
  markDesktopHeard(socket);
  if (leg.revoked) return;
  if (liveDesktops.get(deviceId)?.socket !== socket) return;
  socket.isAlive = true;
  // Oversize is answered ON this leg and the leg stays open: cutting it here
  // reaches every attached phone as a relay outage over one bad frame.
  if (rejectOversizeFrame(socket, raw, maxFrameBytes, announced, isBinary)) return;
  if (isBinary) {
    const frame = decodeRelayBinaryFrame(raw);
    if (!frame) return;
    const phone = entry.clients.get(frame.clientId);
    // Admission is per phone leg, so a congested phone slows nothing but
    // itself — this desktop socket is never paused for one consumer.
    if (!phone) return;
    noteDesktopTurn(phone);
    deliverToPhone(phone, frame.data, frame.droppable);
    return;
  }
  let message;
  try {
    message = JSON.parse(raw.toString());
  } catch {
    return;
  }
  const handler = DESKTOP_FRAME_HANDLERS.get(message.type);
  if (handler) {
    handler(leg, message);
    return;
  }
  // Media proxy frames: head, body chunks, then end. The relay only
  // forwards them; the desktop owns status, headers and byte windows so
  // both remote surfaces cache and seek by identical rules.
  if (typeof message.type === 'string' && message.type.startsWith('media-')) {
    forwardMediaFrame(entry, message);
  }
}

function createLegPathReader(entry, clientId, maxFrameBytes) {
  let ceilingKey = '';
  let ceilings = uplinkCeilings({
    capacity: UNDECLARED_CAPACITY_BYTES,
    clientId,
    policy: maxFrameBytes,
  });
  return () => {
    const desktop = entry.socket || null;
    const leg = desktop?.uplinkLeg || null;
    const capacity = leg ? leg.capacity : UNDECLARED_CAPACITY_BYTES;
    const textFrames = leg?.textFrames === true;
    const key = `${capacity}:${textFrames}`;
    if (key !== ceilingKey) {
      ceilingKey = key;
      ceilings = uplinkCeilings({ capacity, clientId, textFrames, policy: maxFrameBytes });
    }
    return { desktop, textFrames, binary: ceilings.binary, text: ceilings.text };
  };
}

/** Phone -> desktop, telling the phone when there is no desktop leg to carry
 *  the frame (a refusal for any other reason has its own handling). */
function uplink(socket, desktop, payload) {
  if (sendUplink(socket, desktop, payload)) return;
  if (!desktop || desktop.readyState !== desktop.OPEN) signalPhoneDesktopGone(socket, true);
}

// One frame from a phone: a liveness probe is answered here, everything else
// rides up the desktop leg inside the routing envelope.
function handlePhoneFrame(socket, clientId, legPath, raw, isBinary, onPhoneTurn) {
  const announced = noteIngressDelivery(socket);
  socket.isAlive = true;
  const path = legPath();
  const limit = isBinary ? path.binary : path.text;
  if (rejectOversizeFrame(socket, raw, limit, announced)) return;
  if (isBinary) {
    onPhoneTurn();
    uplink(socket, path.desktop, encodeRelayBinaryFrame({ clientId, data: raw }));
    return;
  }
  const text = raw.toString();
  // Phone liveness probe: answered at the relay — reaching this hop is the
  // question being asked (a dead desktop closes this leg outright).
  if (text.startsWith('{"ping"')) {
    try {
      socket.send('{"pong":1}');
    } catch {
      /* surfaced as close */
    }
    return;
  }
  onPhoneTurn();
  const envelope = path.textFrames
    ? encodeRelayBinaryFrame({ clientId, data: raw, text: true })
    : JSON.stringify({ type: 'frame', clientId, data: text });
  uplink(socket, path.desktop, envelope);
}

// `browserClientId` is the per-browser credential the relay authenticated when
// the leg upgraded. The desktop keys per-client trust on it; a phone cannot
// choose it. Omitted when absent so older desktops see the envelope they know.
function clientOpenEnvelope(clientId, browserClientId) {
  return typeof browserClientId === 'string' && browserClientId
    ? { type: 'client-open', clientId, browserClientId }
    : { type: 'client-open', clientId };
}

export function runClientLeg(entry, sendJson, socket, browserClientId = null, options = {}) {
  const {
    maxFrameBytes = MAX_FRAME_BYTES,
    inflightCeiling = MAX_INFLIGHT_BYTES,
    ingress,
    rawSocket = null,
    deviceId = entry.deviceId || '',
    liveDesktops = null,
  } = options;
  const clientId = randomUUID();
  socket.browserClientId = browserClientId;
  socket.inflightCeiling = inflightCeiling;
  socket.sweepTarget = `role=phone device=${String(deviceId).slice(0, 8)} client=${clientId.slice(0, 8)}`;
  const legPath = createLegPathReader(entry, clientId, maxFrameBytes);
  socket.oversizeLimitFor = (binary) => {
    const path = legPath();
    return binary ? path.binary : path.text;
  };
  socket.oversizeSignal = (bytes, limit) => signalPhoneOversize(socket, bytes, limit);
  trackLegIngress(socket, rawSocket, { ...ingress, limit: maxFrameBytes });
  entry.clients.set(clientId, socket);
  socket.attached = true;
  const legOpenedAt = Date.now();
  announcePhone(entry, sendJson, clientId, socket);
  // The phone's first frame after a challenge is its hello; the desktop owes
  // the answer from then on.
  const onPhoneTurn = () => {
    if (socket.handshakeTurn === 'hello') awaitDesktopTurn(entry, socket, 'ready');
  };
  socket.isAlive = true;
  socket.on('pong', () => {
    socket.isAlive = true;
  });
  socket.on('error', () => {
    /* surfaced as close */
  });
  socket.on(
    'message',
    guarded('phone frame', (raw, isBinary) => handlePhoneFrame(socket, clientId, legPath, raw, isBinary, onPhoneTurn))
  );
  socket.on('close', (code, reason) => {
    socket.attached = false;
    endHandshakeWatch(socket);
    releaseLeg(socket);
    releaseIngressLeg(socket);
    entry.clients.delete(clientId);
    // The PC logs who hung up, so its own log explains a phone that keeps reconnecting.
    sendJson(entry.socket, {
      type: 'client-close',
      clientId,
      code,
      reason: [...String(reason || '')].slice(0, 60).join(''),
    });
    if (!entry.socket && entry.clients.size === 0 && liveDesktops?.get(deviceId) === entry) {
      if (entry.offlineTimer) clearTimeout(entry.offlineTimer);
      entry.offlineTimer = null;
      liveDesktops.delete(deviceId);
    }
    console.log(
      `[relay] phone leg closed device=${String(deviceId).slice(0, 8)}` +
        ` client=${clientId.slice(0, 8)}` +
        ` code=${code} reason=${String(reason || '').slice(0, 60)}` +
        ` lived=${Date.now() - legOpenedAt}ms`
    );
  });
}
