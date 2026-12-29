// One relay socket's life for the phone's connector: the E2EE handshake, the sealed frame lanes (plain relay, or the transport peer),
// the keepalive and wake probes, and the ways the socket ends (closed, recycled, parked for the desktop's return).
import type { SentClaim, TransportSink, TransportWriter } from '../../../packages/protocol-client/src/index.ts';
import {
  createRelayE2EEClientHandshake,
  createRelayE2EEResume,
  isRelayE2EEChallenge,
  verifyRelayE2EEResumed,
  type RelayE2EEChannel,
  type RelayE2EEChallenge,
  type RelayE2EEPairingMaterial,
} from '../../desktop/src/shared/remote-e2ee.ts';
import {
  createRemoteTransportPeer,
  remoteTransportOptIn,
  CarrierDeparture,
  type RemoteTransportPeer,
} from '../../desktop/src/renderer/remote-transport-peer.ts';
import {
  createRemoteTransportMediaClient,
  type RemoteTransportMediaClient,
} from '../../desktop/src/renderer/remote-transport-media-client.ts';
import { webPageLane, type WebPageSession } from '../../desktop/src/renderer/remote-web-page-client.ts';
import { SILENT_CALL_PROBE_MS } from '../../desktop/src/renderer/remote-shim-call-watch.ts';
import {
  FRAME_NOT_SENT_MESSAGE,
  REMOTE_TRANSPORT_CHUNK_BYTES,
  remoteTransportWithBase64,
} from '../../desktop/src/shared/remote-transport.ts';
import { WEB_PAGE_VERSION } from '../../desktop/src/shared/remote-web-page.ts';
import {
  CLOSE_DESKTOP_OFFLINE,
  DEVICE_KEY_REQUIRED_CLOSE,
  DEVICE_KEY_UNAVAILABLE,
  DEVICE_KEY_WITHHELD,
  deviceKeysOn,
  isVersionRefusedClose,
  terminalOfClose,
} from './phone-status.ts';
import type { RelayConnectorDeps, RelaySocket } from './relay-connector.ts';

/** A frame the client wrote: a request when it has both. */
type Frame = { id?: unknown; method?: unknown } | null;

/** A socket whose desktop leg went away while the relay kept it: the relay re-challenges it when the desktop returns, so the
 *  next open takes it over instead of dialing again. Frames that arrive meanwhile (the new challenge) wait in `inbox`. */
export interface ParkedSocket {
  readonly ws: RelaySocket;
  readonly inbox: unknown[];
  /** True when the relay parked this socket on `desktop-gone` (PC offline); false when parked on a replacement challenge. */
  readonly offline?: boolean;
}

/** What the connector's sessions share: the transport peer and session that own the socket now, and the parked socket, if any. */
export interface ConnectorState {
  active: RemoteTransportPeer | null;
  current: RelaySession | null;
  parked: ParkedSocket | null;
}

/** Challenges a joining socket may answer again after its first one: each is one desktop leg replaced mid-handshake. */
const MAX_HANDSHAKE_RESTARTS = 2;
/** Socket opening and waiting for the E2EE handshake must finish within these; an offline-parked socket waits on the relay's hold. */
const OPEN_DEADLINE_MS = 12_000;
const HANDSHAKE_DEADLINE_MS = 10_000;
const CLOSE_PROTOCOL_ERROR = 1002;
const CLOSE_HANDSHAKE_TIMEOUT = 4408;
export const CLOSE_NORMAL = 1000;
/** The logical end of a session whose desktop leg went away while the relay kept the socket. */
const CLOSE_DESKTOP_LEG_GONE = 1012;
/** This page ended a socket for a reason of its own (keepalive, wake probe, failed view sync, a broken frame); the reason says which. */
export const CLOSE_PHONE_ENDED = 4000;
/** What a close frame may say. The frame is cleartext to the relay, and a caller's reason can carry feed ids or exception text
 *  (`feed gap on <feed>`, `reducer failed on <feed>: <error>`, `transport failed: <error>`): only its category leaves this page. */
const CLOSE_CATEGORIES: readonly string[] = [
  'background',
  'aborted',
  'frame failed',
  'transport failed',
  'keepalive timed out',
  'wake probe unanswered',
  'wake dial restarted',
  'wake recycle',
  'network changed',
  'view sync failed',
  'relay connection timed out',
  'relay handshake timed out',
  'feed gap',
  'reducer failed',
  'invalid json',
  'frame is not an object',
  'bad notification',
  'response to unknown request',
  'bad error body',
  'core silent',
  'feed restore failed',
  'feed restore refused',
  'handshake failed',
  'version refused',
  'attempt failed',
  'connect timed out',
  'abandoned',
  'client closed',
  'resume failed',
  DEVICE_KEY_WITHHELD,
  DEVICE_KEY_UNAVAILABLE,
];
export const closeCategory = (reason: string): string =>
  CLOSE_CATEGORIES.find((c) => reason === c || reason.startsWith(`${c} `) || reason.startsWith(`${c}:`)) ?? 'other';
/** Keepalive: the relay answers a cleartext `{"ping":1}` with `{"pong":1}`; a socket silent this long is probed, and one
 *  whose probe stays unanswered is recycled. */
const KEEPALIVE_TICK_MS = 5_000;
const SILENCE_BEFORE_PING_MS = 25_000;
const PONG_DEADLINE_MS = 10_000;
/** The longest silence any leg is allowed: what the keepalive allows one. */
const MAX_ALLOWANCE_MS = SILENCE_BEFORE_PING_MS + PONG_DEADLINE_MS;
/** A foreground wake probes at once; frames still arriving this long after the probe prove a live leg, earlier ones may be a frozen page's backlog. */
const WAKE_PROBE_MS = 2_500;
export const WAKE_TRAFFIC_PROOF_MS = 1_000;
const PING = '{"ping":1}';
const textEncoder = new TextEncoder();
const monotonicNow = (): number => (typeof performance !== 'undefined' ? performance.now() : Date.now());

const timers = {
  setTimeout: (callback: () => void, ms: number): unknown => setTimeout(callback, ms),
  clearTimeout: (handle: unknown): void => clearTimeout(handle as ReturnType<typeof setTimeout>),
};

function closeSocket(ws: RelaySocket, code?: number, reason?: string): void {
  try {
    if (code === undefined) ws.close();
    else ws.close(code, reason);
  } catch {
    // already gone
  }
}

/** Closes the parked socket (if any) and forgets it; a code and reason are sent only when given. */
export function closeParked(state: ConnectorState, code?: number, reason?: string): void {
  const parked = state.parked;
  if (!parked) return;
  state.parked = null;
  closeSocket(parked.ws, code, reason);
}

export interface RelaySessionInit {
  readonly state: ConnectorState;
  readonly deps: RelayConnectorDeps;
  readonly ws: RelaySocket;
  /** Where a socket of this target is dialed: the next leg of a kept session is dialed there. */
  readonly url: string;
  readonly pairing: RelayE2EEPairingMaterial;
  /** The parked socket this session takes over; its queued frames are replayed first. */
  readonly reuse: ParkedSocket | null;
  readonly sink: TransportSink;
  /** Settle the open: the writer once the desktop's `e2ee-ready` is authenticated, an error if the socket ends first. */
  readonly resolve: (writer: TransportWriter) => void;
  readonly reject: (error: Error) => void;
}

export class RelaySession {
  private readonly state: ConnectorState;
  private readonly deps: RelayConnectorDeps;
  /** The socket that carries the session now: a kept session's next leg replaces it. */
  private ws: RelaySocket;
  private readonly url: string;
  private readonly pairing: RelayE2EEPairingMaterial;
  private readonly reuse: ParkedSocket | null;
  private readonly sink: TransportSink;
  private readonly resolveOpen: (writer: TransportWriter) => void;
  private readonly rejectOpen: (error: Error) => void;
  private readonly writer: TransportWriter;
  private readonly wsDeparture: CarrierDeparture;
  private readonly keepalive: ReturnType<typeof setInterval>;
  private readonly now: () => number;

  private channel: RelayE2EEChannel | null = null;
  private mediaSid = '';
  private binaryFrames = false;
  private peer: RemoteTransportPeer | null = null;
  /** The media lane's client on the transport stream, offered to the page's media worker once the session is ready. */
  private media: RemoteTransportMediaClient | null = null;
  /** This session as the PC pages shown on the phone use it (docs/remote-web-page.md). */
  private readonly webPage: WebPageSession = {
    send: (message) => this.peer?.send(message) ?? Promise.reject(new Error(FRAME_NOT_SENT_MESSAGE)),
    sendData: (id, flags, bytes) =>
      this.peer?.sendWebPageData(id, flags, bytes) ?? Promise.reject(new Error(FRAME_NOT_SENT_MESSAGE)),
  };
  private webPageOffered = false;
  // The current challenge offered the transport: a transcript in `e2ee-ready` is then expected, and without the offer forbidden.
  private offerSeen = false;
  // The hello sent answered a challenge without the device-key offer, so it presented no key.
  private keyless = false;
  // The hello sent answered the offer without a key: the pairing's durable record could not give one.
  private keyUnavailable = false;
  // This page ended the attempt for its device key (`CloseInfo.deviceKey`).
  private keyEnd: 'withheld' | 'unavailable' | undefined;
  private ready = false;
  private finished = false;
  private quiet = false;
  // Hidden or probed since it last proved itself: its death is the cost of the background, not an outage.
  private unproven = false;
  // Requests sent and not yet answered: a keepalive recycle is invisible only while nothing waits on the socket.
  private readonly inflight = new Set<unknown>();
  private challengesSeen = 0;
  private generation = 0;
  private wakeGeneration = 0;
  private lastTrafficGeneration = 0;
  private lastTrafficAt = Date.now();
  private lastTrafficMono: number;
  private pingSentMono: number;
  private awaitingPong = false;
  private wakeTimer: ReturnType<typeof setTimeout> | undefined;
  /** The watch on a leg a call waits on, in front: the moment its silence counts from, and the next look (none while a probe is out). */
  private silence: { readonly from: number; readonly timer: ReturnType<typeof setTimeout> | undefined } | undefined;
  /** Legs given up as silent since the line last proved itself (`allowance`). */
  private silentLegs = 0;
  /** A leg went quiet for longer than normal under a waiting call and then delivered: the line is slow, until a full frame crosses it in
   *  normal time. */
  private slow = false;
  private deadline: ReturnType<typeof setTimeout> | undefined;
  private inbound: Promise<void> = Promise.resolve();
  private outbound: Promise<void> = Promise.resolve();
  /** The relay leg ended and the session is kept for the next one (the PC keeps its side): the client sees no close, its sends wait
   *  in the transport, and a resume on a new socket takes it up again. */
  private kept = false;
  /** The socket a kept session is being resumed on, until the PC's `e2ee-resumed` or the end of the attempt. */
  private resuming: {
    ws: RelaySocket;
    deadline: ReturnType<typeof setTimeout>;
    challenge: string | null;
    inbox: unknown[];
  } | null = null;
  /** A suspension still completing (what was handed to the socket leaving first); `woken` once the page came back meanwhile. */
  private suspending: { woken: boolean } | null = null;

  constructor(init: RelaySessionInit) {
    this.state = init.state;
    this.deps = init.deps;
    this.ws = init.ws;
    this.url = init.url;
    this.pairing = init.pairing;
    this.reuse = init.reuse;
    this.sink = init.sink;
    this.resolveOpen = init.resolve;
    this.rejectOpen = init.reject;
    this.now = init.deps.now ?? monotonicNow;
    this.lastTrafficMono = this.now();
    this.pingSentMono = this.lastTrafficMono;
    if (init.reuse?.offline) {
      if (init.reuse.inbox.length === 0) this.deps.desktopOffline?.();
    } else {
      this.deadline = setTimeout(
        () => this.fail(CLOSE_HANDSHAKE_TIMEOUT, 'relay connection timed out'),
        init.reuse ? HANDSHAKE_DEADLINE_MS : OPEN_DEADLINE_MS
      );
    }
    this.deps.signal?.addEventListener('abort', this.onAbort, { once: true });
    // The plain (untransported) leg's own queue: a frame has left once the socket's buffer holds no more than what was sent after it.
    this.wsDeparture = new CarrierDeparture(
      () => this.ws.bufferedAmount,
      () => !this.finished,
      timers
    );
    this.writer = {
      send: (text, claim) => this.send(JSON.parse(text) as Frame, claim),
      // A Uint8Array field goes raw on a binary-record session, as standard base64 on any other.
      sendValue: (frame, claim, wire) => this.send(frame, claim, wire),
      link: () => this.peer?.link(),
      close: (code, reason) => this.fail(code, reason),
      settled: () => this.settled(),
    };
    // A socket silent for a while is probed; one whose probe stays unanswered is half dead and is recycled.
    this.keepalive = setInterval(() => this.keepaliveTick(), KEEPALIVE_TICK_MS);
    this.state.current = this;

    const ws = this.ws;
    this.carry(ws);
    ws.onopen = () => {
      this.arm(HANDSHAKE_DEADLINE_MS);
      this.deps.encrypting?.();
    };
    if (init.reuse) for (const data of init.reuse.inbox) this.received(data);
  }

  /** `ws` carries this session: its frames are handled in order, and its end ends the session or, for a resumable one, keeps it. */
  private carry(ws: RelaySocket): void {
    ws.onmessage = (event) => this.received(event.data);
    this.endsWith(ws);
  }

  /** One frame of the socket that carries the session, handled in arrival order. */
  private received(data: unknown): void {
    const wakeGeneration = this.wakeGeneration;
    const before = this.lastTrafficMono;
    this.lastTrafficAt = Date.now();
    this.lastTrafficMono = this.now();
    this.lastTrafficGeneration = wakeGeneration;
    this.awaitingPong = false;
    this.gauge(before, typeof data === 'string' ? 0 : (data as ArrayBuffer).byteLength);
    this.inbound = this.inbound
      .then(() => (this.finished ? undefined : this.handle(data, wakeGeneration)))
      .catch(() => this.fail(CLOSE_PROTOCOL_ERROR, 'frame failed', true));
  }

  /** What the frame that just came, `before` being when the one ahead of it did, says of the line's speed. */
  private gauge(before: number, bytes: number): void {
    if (this.silence && this.lastTrafficMono - Math.max(before, this.silence.from) > SILENT_CALL_PROBE_MS) {
      this.slow = true;
    } else if (bytes >= REMOTE_TRANSPORT_CHUNK_BYTES && this.lastTrafficMono - before <= SILENT_CALL_PROBE_MS) {
      this.slow = false;
      if (this.silentLegs === 0) return;
      this.silentLegs = 0;
      this.watchSilence();
    }
  }

  /** The receive work already accepted is done: this session's own chain, then the transport peer's (authentication, assembly). */
  private async settled(): Promise<void> {
    for (let chain = this.inbound; ; chain = this.inbound) {
      await chain.catch(() => undefined);
      await this.peer?.settled().catch(() => undefined);
      if (chain === this.inbound) return;
    }
  }

  private visible(): boolean {
    return this.deps.visible?.() ?? true;
  }

  private endsWith(ws: RelaySocket): void {
    ws.onclose = (event) => {
      // The PC asked for the device key that the challenge it answered never offered: the offer was removed on the way.
      const keyRequired =
        event.code === DEVICE_KEY_REQUIRED_CLOSE.code && event.reason === DEVICE_KEY_REQUIRED_CLOSE.reason;
      if (keyRequired && this.keyless) {
        this.keyEnd = 'withheld';
        this.finish(CLOSE_PROTOCOL_ERROR, DEVICE_KEY_WITHHELD, true);
        return;
      }
      // The PC takes this pairing only with its key, which this page could not read: redialing reads it no better.
      if (keyRequired && this.keyUnavailable) {
        this.keyEnd = 'unavailable';
        this.finish(CLOSE_PROTOCOL_ERROR, DEVICE_KEY_UNAVAILABLE, true);
        return;
      }
      // No leg resumes a session the PC refused this page's version on; the refusal, if it came, is handled before the close.
      if (isVersionRefusedClose(event.code, event.reason)) {
        void this.settled().then(() => this.finish(event.code, event.reason, true));
        return;
      }
      // The network or the relay ended a leg the PC keeps the session of: the next leg resumes it.
      if (this.legLost(event.code, event.reason) && this.keep(event.code, event.reason)) this.resumeKept();
      else this.finish(event.code, event.reason, true);
    };
    ws.onerror = () => {};
  }

  // Keeping the session across relay legs.

  /** A close that ends only the leg, not the session: neither the PC offline nor a close that ends the pairing. */
  private legLost(code: number, reason: string): boolean {
    return code !== CLOSE_DESKTOP_OFFLINE && !terminalOfClose(code, reason, deviceKeysOn(this.deps));
  }

  /** A ready transport session whose handshake both ends declared resumable. */
  private resumable(): boolean {
    return this.ready && !this.finished && !this.kept && this.peer !== null && this.channel?.resumeKey != null;
  }

  /** Ends the current leg and keeps the session for the next one; false when the session cannot be kept (it ends as before). */
  private keep(code: number, reason: string): boolean {
    if (!this.resumable()) return false;
    this.kept = true;
    this.deps.kept?.();
    this.clearWakeTimer();
    this.unwatch();
    this.awaitingPong = false;
    this.unproven = false;
    const ws = this.ws;
    ws.onmessage = null;
    ws.onclose = null;
    closeSocket(ws, code === CLOSE_NORMAL ? CLOSE_NORMAL : CLOSE_PHONE_ENDED, closeCategory(reason));
    void this.peer?.park(false);
    webPageLane.kept(this.webPage);
    return true;
  }

  /** A kept session dials its next leg now, unless the page is away (the wake does) or a dial is already under way. True while the
   *  session is kept. */
  resumeKept(): boolean {
    if (!this.kept || this.finished) return false;
    if (this.resuming || !this.visible()) return true;
    let ws: RelaySocket;
    try {
      ws = this.deps.createSocket(this.url);
    } catch {
      this.giveUp(null, 'resume failed');
      return false;
    }
    ws.binaryType = 'arraybuffer';
    const attempt = {
      ws,
      challenge: null as string | null,
      inbox: [] as unknown[],
      deadline: setTimeout(() => this.giveUp(attempt, 'resume failed'), OPEN_DEADLINE_MS),
    };
    this.resuming = attempt;
    let chain = Promise.resolve();
    ws.onerror = () => {};
    ws.onclose = (event) => this.giveUp(attempt, 'resume failed', undefined, event);
    ws.onmessage = (event) => {
      chain = chain
        .then(() => this.resumeFrame(attempt, event.data))
        .catch(() => this.giveUp(attempt, 'resume failed'));
    };
    return true;
  }

  /** One frame of the leg a kept session is resumed on, before the PC's answer. */
  private async resumeFrame(attempt: NonNullable<RelaySession['resuming']>, data: unknown): Promise<void> {
    if (this.resuming !== attempt) {
      // Resumed on this socket: what follows the answer is the session's, still in arrival order.
      if (!this.finished && this.ws === attempt.ws) this.received(data);
      return;
    }
    if (typeof data !== 'string') return;
    const word = JSON.parse(data) as Record<string, unknown> | null;
    if (!word || typeof word !== 'object' || 'pong' in word) return;
    if (word.resync === 'desktop-gone') {
      this.giveUp(attempt, 'resume failed', { inbox: [], offline: true });
      return;
    }
    if ('resync' in word) return;
    const channel = this.channel;
    if (isRelayE2EEChallenge(word)) {
      // A PC that keeps no session (an older one), or a second challenge (its leg was replaced): this leg's challenge is answered
      // with a full hello by the connection that takes the socket over.
      if (attempt.challenge !== null || word.resume !== 1 || !channel) {
        this.giveUp(attempt, 'resume failed', { inbox: [data] });
        return;
      }
      attempt.challenge = word.challenge;
      attempt.inbox = [data];
      const resume = await createRelayE2EEResume(channel, this.mediaSid, word.challenge);
      if (this.resuming !== attempt) return;
      if (!resume) {
        this.giveUp(attempt, 'resume failed', { inbox: attempt.inbox });
        return;
      }
      attempt.ws.send(JSON.stringify(resume));
      return;
    }
    if (attempt.challenge === null || !channel) return;
    if (word.type === 'e2ee-resume-refused') {
      this.giveUp(attempt, 'resume failed', { inbox: attempt.inbox });
      return;
    }
    if (word.type !== 'e2ee-resumed') return;
    const proven = await verifyRelayE2EEResumed(channel, this.mediaSid, attempt.challenge, word);
    if (this.resuming !== attempt) return;
    // A PC that cannot prove the session is not this session's PC: nothing of the session goes on that leg.
    if (!proven) {
      this.giveUp(attempt, 'resume failed');
      return;
    }
    clearTimeout(attempt.deadline);
    this.resuming = null;
    this.kept = false;
    this.ws = attempt.ws;
    this.lastTrafficAt = Date.now();
    this.lastTrafficMono = this.now();
    this.pingSentMono = this.lastTrafficMono;
    this.endsWith(attempt.ws);
    this.peer?.resumeRelay();
    webPageLane.resumed(this.webPage);
    this.watchSilence();
    // The PC's proof of the session on this leg is fresh word from it.
    this.sink.progress?.();
    this.deps.resumed?.();
  }

  /** The resume attempt (or a kept session with none) ends: the session ends as a lost connection, so the client reconnects as it
   *  always did, from its feed positions. `handover`: the leg's socket is parked with what it said (a challenge the connection that
   *  takes it over answers with a full hello), else it is closed. `closed`: the relay's close of the leg, which ends the session
   *  with its own code and reason when it is more than a lost leg (the PC offline, the pairing revoked). */
  private giveUp(
    attempt: NonNullable<RelaySession['resuming']> | null,
    reason: string,
    handover?: { inbox: unknown[]; offline?: boolean },
    closed?: { code: number; reason: string }
  ): void {
    if (attempt) {
      if (this.resuming !== attempt) return;
      this.endDial(attempt, reason, handover);
    }
    if (!this.kept) return;
    this.kept = false;
    if (closed && !this.legLost(closed.code, closed.reason)) {
      this.finish(closed.code, closed.reason, true);
      return;
    }
    this.quiet = true;
    this.finish(CLOSE_NORMAL, reason, false);
  }

  // Page lifecycle hooks, reached through the connector.

  /** The page is back from a suspension: a kept session dials its next leg, and one whose suspension is still completing dials it
   *  once that suspension has kept it. True while the session is kept. */
  woke(): boolean {
    if (this.suspending) this.suspending.woken = true;
    return this.resumeKept();
  }

  unprove(): void {
    if (this.finished) return;
    this.unproven = true;
    this.wakeGeneration += 1;
    this.clearWakeTimer();
    this.unwatch();
    // The page may come back on another network: what this line was like says nothing of that one.
    this.silentLegs = 0;
    this.slow = false;
  }

  /** False for a socket that is still opening or handshaking: nothing to prove yet, and a wake must not recycle a healthy first dial.
   *  `proofMs`: how long after the probe a frame must come to prove the leg. A `patient` probe, a waiting call's, gives the leg up on
   *  the session's one judgement of silence: nothing came for its `allowance`, nor for the pong's own time after the probe. A return
   *  to the front asks for the pong's time alone: it comes once per return, so a slow line loses no more than that one leg to it. */
  probe(proofMs = WAKE_TRAFFIC_PROOF_MS, patient = true): boolean {
    if (this.finished || !this.ready || this.kept) return false;
    if (this.wakeTimer !== undefined) return true;
    this.unproven = true;
    this.wakeGeneration += 1;
    const wakeGeneration = this.wakeGeneration;
    const sentAt = this.now();
    this.pingSentMono = sentAt;
    this.sendPing();
    const judge = (): void => {
      this.wakeTimer = undefined;
      if (this.wakeGeneration !== wakeGeneration) return;
      // A leg still delivering a backlog queues the pong behind it.
      if (this.lastTrafficGeneration === wakeGeneration && this.lastTrafficMono - sentAt >= proofMs) {
        this.proven();
        return;
      }
      const left = patient ? this.lastTrafficMono + this.allowance() + WAKE_PROBE_MS - this.now() : 0;
      if (left > 0) this.wakeTimer = setTimeout(judge, left);
      else this.giveUpLeg('wake probe unanswered', patient);
    };
    this.wakeTimer = setTimeout(judge, WAKE_PROBE_MS);
    return true;
  }

  /** How long a leg of this session may deliver nothing before it is asked whether it lives. Each leg given up as silent doubles it, up to
   *  the keepalive's bound: a line whose single frames take longer than one allowance gets them within the next. It is normal again once
   *  the line proved itself: a full frame crossed in normal time (`gauge`), or everything asked was answered on a line never seen slow
   *  (`deliver`), so that the legs given up were dead ones. */
  private allowance(): number {
    return Math.min(SILENT_CALL_PROBE_MS * 2 ** this.silentLegs, MAX_ALLOWANCE_MS);
  }

  /** `silent`: it stayed silent for its whole allowance, which the next leg is given more of. */
  private giveUpLeg(reason: string, silent = true): void {
    if (silent) this.silentLegs += 1;
    this.deps.unresponsive?.();
    this.recycle(CLOSE_NORMAL, reason);
  }

  /** While a call waits in front, a leg silent for its allowance is probed, whatever arrived since the call left. Only a resumable
   *  session's: the PC pings its relay leg every 2 s, so silence means the leg is gone or one frame takes that long to cross, and giving
   *  a leg up costs no more than a redial. */
  private watchSilence(): void {
    const watched = this.silence;
    this.unwatch();
    if (this.inflight.size === 0 || !this.resumable() || this.suspending || !this.visible()) return;
    const now = this.now();
    const allowed = this.allowance();
    const from = watched?.from ?? (now - this.lastTrafficMono < allowed ? this.lastTrafficMono : now);
    const due = Math.max(this.lastTrafficMono, from) + allowed;
    const look = (): void => {
      // A direct path in use answers the calls and has its own watch: the relay's silence counts from here.
      if (!this.onRelay()) this.unwatch();
      else if (this.now() - Math.max(this.lastTrafficMono, from) >= allowed) {
        this.probe(0);
        return;
      }
      this.watchSilence();
    };
    // A probe's own verdict starts the next look.
    const timer = this.wakeTimer === undefined ? setTimeout(look, Math.max(0, due - now)) : undefined;
    this.silence = { from, timer };
  }

  private onRelay(): boolean {
    return this.peer?.diagnostics().path === 'relay';
  }

  private unwatch(): void {
    clearTimeout(this.silence?.timer);
    this.silence = undefined;
  }

  restartIfStale(force: boolean): boolean {
    if (this.finished || this.ready || (!force && !this.unproven)) return false;
    this.quiet = true;
    this.fail(CLOSE_NORMAL, 'wake dial restarted', true);
    return true;
  }

  /** Recycle a live or dialing socket immediately (after a freeze or network switch) instead of waiting on a probe. A kept
   *  session's dial on the old network starts over. */
  recycleNow(reason: string): boolean {
    if (this.finished) return false;
    if (this.kept && this.resuming) this.giveUpDial();
    this.recycle(CLOSE_NORMAL, reason);
    return true;
  }

  /** Drops the resume dial under way, the session staying kept for the next. */
  private giveUpDial(): void {
    if (this.resuming) this.endDial(this.resuming, 'aborted');
  }

  private endDial(
    attempt: NonNullable<RelaySession['resuming']>,
    reason: string,
    handover?: { inbox: unknown[]; offline?: boolean }
  ): void {
    clearTimeout(attempt.deadline);
    this.resuming = null;
    const { ws } = attempt;
    ws.onmessage = null;
    ws.onclose = null;
    if (!handover) {
      closeSocket(ws, CLOSE_PHONE_ENDED, closeCategory(reason));
      return;
    }
    closeParked(this.state);
    this.parkSocket(ws, handover.inbox, handover.offline === true);
    if (handover.offline) this.deps.desktopOffline?.();
  }

  silentSince(since: number): boolean {
    return this.wakeTimer === undefined && this.lastTrafficAt < since;
  }

  silentFor(windowMs: number): boolean {
    if (!this.ready || this.kept) return true;
    return this.wakeTimer === undefined && this.now() - this.lastTrafficMono >= windowMs;
  }

  retire(): void {
    this.fail(CLOSE_NORMAL, 'view sync failed', true);
  }

  /** What was handed to the socket (the background report) leaves first, then the transport says it is suspended. A resumable
   *  session is kept for the next leg instead of ended: the PC keeps its side, and the wake resumes it. */
  suspend(): void {
    this.quiet = true;
    this.wakeGeneration += 1;
    this.clearWakeTimer();
    this.unwatch();
    if (this.kept) {
      this.giveUpDial();
      return;
    }
    if (this.resumable()) {
      const peer = this.peer;
      const suspension = { woken: false };
      this.suspending = suspension;
      this.outbound = this.outbound
        .then(() => peer?.park(true))
        .catch(() => undefined)
        .finally(() => {
          if (this.suspending === suspension) this.suspending = null;
          if (!this.kept && !this.keep(CLOSE_NORMAL, 'background')) this.fail(CLOSE_NORMAL, 'background');
          else if (suspension.woken) this.resumeKept();
        });
      return;
    }
    this.outbound = this.outbound
      .then(() => this.peer?.suspend())
      .catch(() => undefined)
      .finally(() => this.fail(CLOSE_NORMAL, 'background'));
  }

  // Ending the socket.

  private readonly onAbort = (): void => this.fail(CLOSE_NORMAL, 'aborted', true);

  private clearWakeTimer(): void {
    if (this.wakeTimer === undefined) return;
    clearTimeout(this.wakeTimer);
    this.wakeTimer = undefined;
  }

  private arm(ms: number): void {
    clearTimeout(this.deadline);
    this.deadline = setTimeout(() => this.fail(CLOSE_HANDSHAKE_TIMEOUT, 'relay handshake timed out'), ms);
  }

  private stopTimers(): void {
    clearTimeout(this.deadline);
    this.deadline = undefined;
    this.clearWakeTimer();
    this.unwatch();
    clearInterval(this.keepalive);
    if (this.state.current === this) this.state.current = null;
  }

  /** A new handshake or the end of the socket ends the transport stream with it. */
  private closePeer(): void {
    this.media?.close();
    this.media = null;
    this.peer?.close();
    if (this.state.active === this.peer) this.state.active = null;
    this.peer = null;
    webPageLane.ended(this.webPage);
  }

  /** Ends this attempt exactly once: before ready it rejects the open, after ready it is the sink's one `closed`. */
  private finish(code: number, reason: string, remote: boolean): void {
    if (this.finished) return;
    this.finished = true;
    this.kept = false;
    this.giveUpDial();
    this.deps.signal?.removeEventListener('abort', this.onAbort);
    this.stopTimers();
    this.closePeer();
    if (this.unproven) this.quiet = true;
    this.deps.closed?.(code, reason, {
      ready: this.ready,
      remote,
      quiet: this.quiet,
      ...(this.keyEnd ? { deviceKey: this.keyEnd } : {}),
    });
    if (this.ready) this.sink.closed(code, reason);
    else this.rejectOpen(new Error(`relay socket closed before ready (${code}${reason ? ` ${reason}` : ''})`));
  }

  /** With `bare` (a recycle, not a normal close), the socket is closed with {@link CLOSE_PHONE_ENDED}. The frame carries the
   *  reason's category so the PC's log names why this page ended it; the whole reason stays here (`finish`). */
  private fail(code: number, reason: string, bare = false): void {
    if (this.finished) return;
    // A browser WebSocket throws on any code but 1000 and 3000-4999 (1002 included), leaving the socket open.
    const wire = bare || (code !== CLOSE_NORMAL && (code < 3000 || code > 4999)) ? CLOSE_PHONE_ENDED : code;
    closeSocket(this.ws, wire, closeCategory(reason));
    this.finish(code, reason, false);
  }

  /** Ends the attempt for this pairing's device key (`CloseInfo.deviceKey`), with `reason` as its words. */
  private endForKey(end: 'withheld' | 'unavailable', reason: string): void {
    this.keyEnd = end;
    this.fail(CLOSE_PROTOCOL_ERROR, reason);
  }

  private recycle(code: number, reason: string): void {
    // A leg that stopped answering, or one on a network that went away: the session is kept and its next leg dialed at once.
    if (this.keep(CLOSE_PHONE_ENDED, reason) || this.kept) {
      this.resumeKept();
      return;
    }
    if (this.inflight.size === 0) this.quiet = true;
    this.fail(code, reason, true);
  }

  /** The desktop leg behind this ready session is gone but the relay kept the socket: the session ends (its calls fail
   *  as for any lost connection) and the socket waits for the desktop's next challenge. */
  private park(waiting: unknown[], offline = false): void {
    if (this.finished || !this.ready) return;
    this.finished = true;
    this.deps.signal?.removeEventListener('abort', this.onAbort);
    this.quiet = waiting.length > 0;
    this.stopTimers();
    this.closePeer();
    this.parkSocket(this.ws, waiting, offline);
    const reason = this.quiet ? 'desktop leg replaced' : 'desktop leg gone';
    if (offline) this.deps.desktopOffline?.();
    this.deps.closed?.(CLOSE_DESKTOP_LEG_GONE, reason, { ready: true, remote: false, quiet: this.quiet });
    this.sink.closed(CLOSE_DESKTOP_LEG_GONE, reason);
  }

  /** The relay parked this unready socket for an offline PC: show the PC offline and wait for the next challenge or 4002. */
  private holdOffline(): void {
    if (this.finished || this.ready) return;
    clearTimeout(this.deadline);
    this.deadline = undefined;
    this.deps.desktopOffline?.();
  }

  private parkSocket(ws: RelaySocket, inbox: unknown[], offline: boolean): void {
    const parked: ParkedSocket = { ws, inbox: [...inbox], offline };
    this.state.parked = parked;
    ws.onmessage = (event) => {
      if (typeof event.data === 'string') parked.inbox.push(event.data);
    };
    ws.onclose = (event) => {
      // A socket the connector no longer owns (taken over, or closed by a suspension) says nothing.
      if (this.state.parked !== parked) return;
      this.state.parked = null;
      this.deps.closed?.(event.code, event.reason, { ready: false, remote: true, quiet: false });
    };
  }

  // Keepalive.

  private sendPing(): void {
    try {
      this.sendPlain(PING);
    } catch {
      // surfaces as a close
    }
  }

  private keepaliveTick(): void {
    // A probe that is out judges the leg itself.
    if (this.finished || this.kept || this.wakeTimer !== undefined || !this.visible()) {
      this.awaitingPong = false;
      return;
    }
    const now = this.now();
    if (this.awaitingPong) {
      if (now - this.pingSentMono >= PONG_DEADLINE_MS) this.giveUpLeg('keepalive timed out');
      return;
    }
    if (now - Math.max(this.lastTrafficMono, this.pingSentMono) >= SILENCE_BEFORE_PING_MS) {
      this.pingSentMono = now;
      this.awaitingPong = true;
      this.sendPing();
    }
  }

  /** The leg answered a probe: it is live. Traffic proves it too, whose pong may still be queued behind more of it. */
  private proven(): void {
    this.unproven = false;
    this.watchSilence();
    this.deps.probeAnswered?.();
  }

  // Receiving.

  /** The relay's own cleartext words: a pong answers a probe, `resync: desktop-gone` says the desktop leg left. */
  private clearWord(word: Record<string, unknown>, wakeGeneration: number): boolean {
    if ('pong' in word) {
      if (this.wakeTimer !== undefined && wakeGeneration === this.wakeGeneration) {
        this.clearWakeTimer();
        this.proven();
      }
      return true;
    }
    if ('resync' in word) {
      if (word.resync === 'desktop-gone') {
        if (this.ready) this.park([], true);
        else this.holdOffline();
      } else {
        this.deps.resyncHint?.(word);
      }
      return true;
    }
    return false;
  }

  private async handle(data: unknown, wakeGeneration: number): Promise<void> {
    let sealed: unknown = data;
    if (typeof data === 'string') {
      const parsed: unknown = JSON.parse(data);
      if (parsed && typeof parsed === 'object' && this.clearWord(parsed as Record<string, unknown>, wakeGeneration))
        return;
      if (isRelayE2EEChallenge(parsed)) {
        // A challenge after ready means the desktop leg was replaced: the session ends and the next open answers it.
        if (this.ready) {
          this.park([data]);
          return;
        }
        await this.answerChallenge(parsed);
        return;
      }
      sealed = parsed;
    } else if (this.peer) {
      this.peer.receiveRelay(data);
      return;
    }
    if (!this.channel) throw new Error('relay data before the encryption handshake');
    if (this.peer) throw new Error('relay sent a plain frame on a transport session');
    this.deliver(
      await this.channel.decryptJson(sealed),
      typeof data === 'string' ? data.length : (data as ArrayBuffer).byteLength
    );
  }

  private async answerChallenge(challenge: RelayE2EEChallenge): Promise<void> {
    this.challengesSeen += 1;
    if (this.reuse && this.challengesSeen === 1) this.deps.reused?.();
    this.deps.encrypting?.();
    if (this.challengesSeen > MAX_HANDSHAKE_RESTARTS + 1) throw new Error('duplicate relay encryption challenge');
    const mine = ++this.generation;
    this.channel = null;
    this.closePeer();
    this.binaryFrames = challenge.binaryFrames === 1;
    this.offerSeen = challenge.transportWebrtc === 1 && challenge.binaryFrames === 1;
    this.webPageOffered = typeof challenge.webPage === 'number' && challenge.webPage >= WEB_PAGE_VERSION;
    this.arm(HANDSHAKE_DEADLINE_MS);
    const webrtc = this.deps.webrtc;
    const optIn = webrtc !== undefined && remoteTransportOptIn(challenge, true);
    // Device keys are on only for a phone given them (`RelayConnectorDeps.deviceKey`); off, the hello is 1.5.5's.
    const keys = deviceKeysOn(this.deps);
    // Stored before it is presented: the PC binds the first key a hello of this pairing signs with, and takes no other after.
    const deviceKey = keys && challenge.deviceKey === 1 ? await this.deps.deviceKey?.() : undefined;
    // A PC that offered this pairing device keys offers them on every challenge: one without the offer had it removed on the way,
    // and a hello without the key would let the relay keep this device off it while another device binds its own.
    let offered: boolean | undefined;
    if (keys && challenge.deviceKey !== 1) {
      try {
        offered = await this.deps.deviceKeysOffered?.();
      } catch {
        // The pairing's record cannot be read, so whether the offer was removed is unknown: the page says so instead of redialing.
        if (!this.finished && mine === this.generation) this.endForKey('unavailable', DEVICE_KEY_UNAVAILABLE);
        return;
      }
    }
    if (offered) {
      if (!this.finished && mine === this.generation) this.endForKey('withheld', DEVICE_KEY_WITHHELD);
      return;
    }
    const handshake = await createRelayE2EEClientHandshake(this.pairing, challenge, {
      ...(optIn ? { transportWebrtc: true, resume: true } : {}),
      ...(deviceKey ? { deviceKey } : {}),
    });
    // A newer challenge arrived while this one was being answered.
    if (this.finished || mine !== this.generation) return;
    this.keyless = keys && challenge.deviceKey !== 1;
    this.keyUnavailable = keys && challenge.deviceKey === 1 && !deviceKey;
    const channel = handshake.channel;
    this.channel = channel;
    this.mediaSid = challenge.challenge;
    if (channel.transportEnabled && webrtc) this.startPeer(channel, challenge.challenge, webrtc);
    this.ws.send(JSON.stringify(handshake.hello));
  }

  private startPeer(
    channel: RelayE2EEChannel,
    sessionId: string,
    webrtc: NonNullable<RelayConnectorDeps['webrtc']>
  ): void {
    const hold = webrtc.holdSignals?.();
    const created = createRemoteTransportPeer({
      channel,
      sessionId,
      relay: { send: (bytes) => this.ws.send(bytes), bufferedAmount: () => this.ws.bufferedAmount },
      // The media lane's windows travel on this stream (`transport-media`); everything else is the client's.
      deliver: (message, bytes) => {
        if (this.media?.receive(message) || webPageLane.receive(this.webPage, message)) return;
        this.deliver(message, bytes);
      },
      deliverMedia: (id, frame) => this.media?.receiveFrame(id, frame),
      deliverWebPageData: (id, flags, bytes) => webPageLane.receiveData(this.webPage, id, flags, bytes),
      // Each newly authenticated record of a message still arriving is the core's progress (the peer reports it once, before
      // assembly); the relay's pong and the transport's acknowledgements never reach here.
      progress: () => {
        if (!this.finished) this.sink.progress?.();
      },
      fatal: (error) => {
        if (this.peer === created) this.fail(CLOSE_PROTOCOL_ERROR, `transport failed: ${error.message}`);
      },
      createPeer: webrtc.createPeer,
      ...(hold ? { holdSignals: hold } : {}),
      visible: webrtc.visible,
      timers,
      log: webrtc.log,
    });
    this.peer = created;
    this.state.active = created;
    this.media = createRemoteTransportMediaClient({ send: (message) => created.send(message).then(() => undefined) });
  }

  /** One authenticated application message, whichever lane carried it. */
  private deliver(message: unknown, bytes?: number): void {
    if (this.finished) return;
    if (!this.ready) {
      this.confirmReady(message);
      return;
    }
    const answered = message as { id?: unknown; method?: unknown } | null;
    if (answered && answered.id !== undefined && answered.method === undefined) this.inflight.delete(answered.id);
    if (this.inflight.size === 0 && this.silence) {
      if (!this.slow && this.onRelay()) this.silentLegs = 0;
      this.unwatch();
    }
    // The value is already parsed (the channel or the transport did): it is handed over as it is.
    if (this.sink.message) this.sink.message(message, bytes);
    else this.sink.frame(JSON.stringify(remoteTransportWithBase64(message)));
  }

  private confirmReady(message: unknown): void {
    const hello = message as { type?: unknown; version?: unknown; transcript?: unknown } | null;
    if (hello?.type !== 'e2ee-ready' || hello.version !== 1) throw new Error('relay data before encryption was ready');
    // A transcript answers an offer; one with no offer means the relay stripped the offer.
    if (hello.transcript !== undefined && !this.offerSeen)
      throw new Error('relay encryption handshake transcript mismatch');
    const channel = this.channel;
    if (!channel) throw new Error('relay data before the encryption handshake');
    channel.confirmHandshake(hello);
    this.peer?.confirm();
    this.ready = true;
    clearTimeout(this.deadline);
    this.deadline = undefined;
    const key = channel.mediaKey;
    // The page's media worker takes this session's windows over the stream; one it cannot place there goes on the HTTP lane.
    if (key) this.media?.attach(this.mediaSid);
    webPageLane.opened(this.webPage, this.webPageOffered && channel.binaryRecords);
    this.deps.ready?.(hello as Record<string, unknown>, key ? { sid: this.mediaSid, key } : undefined);
    this.resolveOpen(this.writer);
  }

  // Sending.

  private sendPlain(data: string | Uint8Array): void {
    this.ws.send(data);
    this.wsDeparture.enqueue(typeof data === 'string' ? textEncoder.encode(data).byteLength : data.byteLength);
  }

  private send(request: Frame, claim?: SentClaim, wire?: (bytes: number) => void): void {
    // The call that wrote this request frame handed its own claim down with it; that call alone learns when the frame left.
    // "Left" is local departure: the frame handed to the carrier and the carrier's own buffer empty again (the socket's
    // `bufferedAmount`, or the peer's carrier), never the admission of the frame to a queue and never the core's answer.
    const isRequest = request !== null && request.id !== undefined && request.method !== undefined;
    let left: (() => void) | undefined;
    let notLeft: ((error: Error) => void) | undefined;
    if (isRequest && claim) {
      const receipt = new Promise<void>((resolve, reject) => {
        left = resolve;
        notLeft = reject;
      });
      receipt.catch(() => {});
      claim(receipt);
    }
    // Sealing is asynchronous: chaining keeps wire order equal to send order.
    this.outbound = this.outbound
      .then(async () => {
        const channel = this.channel;
        if (this.finished || !channel) return notLeft?.(new Error(FRAME_NOT_SENT_MESSAGE));
        if (isRequest) {
          this.inflight.add(request?.id);
          this.watchSilence();
        }
        if (this.peer) {
          // Admission resolves here, so later frames keep their order; the departure follows on its own.
          const { departed, bytes } = await this.peer.sendDeparting(request);
          wire?.(bytes);
          if (left) departed.then(left, notLeft);
        } else {
          const plain = remoteTransportWithBase64(request);
          const sealed = this.binaryFrames ? await channel.encryptBinary(plain) : await channel.encryptJson(plain);
          // The leg may have ended while the frame was sealing: it never reaches the relay, and its call is not told it left.
          if (this.finished) return notLeft?.(new Error(FRAME_NOT_SENT_MESSAGE));
          this.sendPlain(sealed);
          wire?.(sealed.length);
          if (left) this.wsDeparture.since(this.wsDeparture.position()).then(left, notLeft);
        }
      })
      .catch((error: unknown) => {
        notLeft?.(error instanceof Error ? error : new Error(String(error)));
        this.fail(CLOSE_PROTOCOL_ERROR, 'frame failed');
      });
  }
}
