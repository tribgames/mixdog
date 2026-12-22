// The phone's `Connector` for packages/protocol-client over the relay.
//
// The relay forwards opaque E2EE envelopes to the desktop's relay leg, which
// decrypts and bridges each frame byte-for-byte to the core (lifecycle-remote
// §9). This module owns only the phone half: answer the leg's challenge, wait
// for its authenticated `e2ee-ready`, then carry one JSON-RPC message per
// sealed frame. Reconnects, resume positions and op reconciliation belong to
// the client library; a closed socket is reported once through the sink.
//
// When the desktop offers the MXT transport (challenge `transportWebrtc` +
// `binaryFrames`) and the page can run WebRTC, the session upgrades: the stream
// core in `remote-transport-peer` carries every message over the relay lane and,
// once negotiated, the direct data-channel carrier (the desktop side of that
// negotiation is the core's carrier, SPEC §4.7).
import type { Connector, Target, TransportWriter } from '../../../packages/protocol-client/src/index.ts';
import type { RelayE2EEDeviceKey, RelayE2EEPairingMaterial } from '../../desktop/src/shared/remote-e2ee.ts';
import {
  CLOSE_NORMAL,
  CLOSE_PHONE_ENDED,
  RelaySession,
  WAKE_TRAFFIC_PROOF_MS,
  closeParked,
  type ConnectorState,
} from './relay-session.ts';

/** The browser WebSocket surface this connector uses. */
export interface RelaySocket {
  binaryType: string;
  readonly bufferedAmount: number;
  onopen: (() => void) | null;
  onmessage: ((event: { data: unknown }) => void) | null;
  onclose: ((event: { code: number; reason: string }) => void) | null;
  onerror: (() => void) | null;
  send(data: string | Uint8Array): void;
  close(code?: number, reason?: string): void;
}

/** How a socket ended: `ready` it had finished the handshake; `remote` the network or the relay ended it (this page did not);
 *  `quiet` this page recycled it on purpose (keepalive, wake probe, background), so no outage should be shown. `deviceKey`: this
 *  page ended the attempt itself for its device key (with device keys on only), the offer `withheld` or the key `unavailable`;
 *  a reason the relay or the PC gave is never read so, whatever its words. */
export interface CloseInfo {
  readonly ready: boolean;
  readonly remote: boolean;
  readonly quiet: boolean;
  readonly deviceKey?: 'withheld' | 'unavailable';
}

export interface RelayConnectorDeps {
  /** Read on every open: the pairing may have been renewed since the last one. */
  pairing(target: Target): RelayE2EEPairingMaterial;
  /** This phone's device key for its pairing, made and stored first when it has none: read when a challenge offers `deviceKey`,
   *  to present it and sign the handshake with it. Null: the pairing has no key it can keep, and no hello presents one. A rejection
   *  fails the attempt (the next one tries again). With neither this nor `deviceKeysOffered` the phone runs with device keys off
   *  (`RELAY_DEVICE_KEYS`), as 1.5.5: no key is asked for or presented, and no close is read as a withheld or unavailable key. */
  deviceKey?(): Promise<RelayE2EEDeviceKey | null>;
  /** Whether this pairing's PC has offered device keys before (kept with the pairing once a challenge offered them): a challenge
   *  without the offer is then answered with no hello, and the attempt ends as `device key withheld`. A rejection fails the
   *  attempt (the next one tries again). */
  deviceKeysOffered?(): Promise<boolean>;
  socketUrl(target: Target): string;
  createSocket(url: string): RelaySocket;
  /** Every socket end, before it reaches the client (pre-ready ends included), so the phone can tell a revoked pairing from a lost network. */
  closed?(code: number, reason: string, info: CloseInfo): void;
  /** The desktop's authenticated `e2ee-ready` (host name, open access, routing caps), once per ready session. */
  ready?(hello: Readonly<Record<string, unknown>>, media?: { sid: string; key: CryptoKey }): void;
  /** The current leg ended without closing the client. Invalidate its wake check before the next leg can deliver. */
  kept?(): void;
  /** A session kept across the end of its relay leg was taken up again on a new one (the PC proved it is the same session): the
   *  client saw no close, nothing was re-requested, and what either side had not acknowledged is being sent again. */
  resumed?(): void;
  /** Whether the page is visible; the keepalive does not run while it is not. */
  visible?(): boolean;
  /** The attempt's end: aborted, nothing is dialed, held or kept open for it. */
  readonly signal?: AbortSignal;
  /** A dial (or the takeover of a parked socket) is starting. */
  dialing?(): void;
  /** A parked socket is being re-keyed for the desktop's return. */
  reused?(): void;
  /** The connection entered a stage: the socket is open and the encryption handshake runs (a new challenge restarts it). */
  encrypting?(): void;
  /** The page gives up on a socket that stopped answering (keepalive or wake probe), just before it closes it. */
  unresponsive?(): void;
  /** The relay answered a wake probe (its pong, or traffic that proves the leg live): the page's wake recovery may go on. */
  probeAnswered?(): void;
  /** The relay parked this socket because the PC currently has no live leg. */
  desktopOffline?(): void;
  /** The relay's cleartext resync hint (any resync but desktop-gone). */
  resyncHint?(word: Readonly<Record<string, unknown>>): void;
  /** Monotonic millisecond clock; defaults to `performance.now()`. */
  now?(): number;
  /** Present only where `RTCPeerConnection` exists: its absence is the transport opt-out. */
  webrtc?: {
    createPeer(configuration: RTCConfiguration): RTCPeerConnection;
    /** The first peer of a page load: settles when the page can afford the direct path's first `RTCPeerConnection`, and the PC's
     *  offer waits for it. Undefined for every later peer (a reconnect), which is never held. */
    holdSignals?(): Promise<unknown> | undefined;
    visible(): boolean;
    log(line: string): void;
  };
}

/** The page lifecycle hooks of the active transport session; no-ops when there is none. */
export interface RelayConnector extends Connector {
  /** The page went hidden: no transport timer runs until `wake`. */
  hidden(): void;
  /** Visible again: release a suspension, recycle on request or a stale/forced unready dial, or probe the live socket (and both transport paths) at once. True when a socket was probed. */
  wake(options?: { force?: boolean; recycle?: string }): boolean;
  /** Probe a currently ready socket (and active transport paths) without releasing a suspension or recycling an unready dial. */
  probe(): boolean;
  /** Nothing has arrived on the live socket since `since`, and no probe is out: a call sent then is worth a probe. */
  silentSince(since: number): boolean;
  /** Nothing has arrived on a ready socket for at least `windowMs` on a monotonic clock, and no probe is out. */
  silentFor(windowMs: number): boolean;
  /** The page stayed in the background: end the socket with 1000 `background` once what was handed to it is sent, and hold every open until `wake`. */
  suspend(): void;
  readonly suspended: boolean;
  /** The socket is alive but unusable (a view sync that keeps failing): close it without a status; the redial that follows is the ordinary, visible one. */
  retire(): void;
}

export function createRelayConnector(deps: RelayConnectorDeps): RelayConnector {
  const state: ConnectorState = { active: null, current: null, parked: null };
  let suspended = false;
  let release: (() => void) | null = null;
  let held: Promise<void> | null = null;

  const away = (): boolean => suspended || deps.visible?.() === false;
  deps.signal?.addEventListener('abort', () => {
    release?.();
    // The abort ends every socket the connector still owns, a parked one (no session, no listener of its own) included.
    closeParked(state);
  });
  const hold = (): Promise<void> => {
    held ??= new Promise<void>((resolve) => {
      release = resolve;
    });
    return held;
  };

  return {
    hidden: () => {
      state.active?.hidden();
      state.current?.unprove();
    },
    wake: (options) => {
      if (suspended || held) {
        suspended = false;
        const resume = release;
        release = null;
        held = null;
        resume?.();
        // A session kept through the background dials its next leg now, or once its suspension has kept it.
        state.current?.woke();
        return false;
      }
      // A recycle drops a resume dial under way on the old network and dials the kept session's next leg at once.
      if (options?.recycle) {
        closeParked(state, CLOSE_PHONE_ENDED, options.recycle);
        state.current?.recycleNow(options.recycle);
        return false;
      }
      if (state.current?.resumeKept()) return false;
      if (state.current?.restartIfStale(options?.force === true)) return false;
      const probing = state.current?.probe(WAKE_TRAFFIC_PROOF_MS, false) ?? false;
      state.active?.wake();
      return probing;
    },
    probe: () => {
      if (suspended || held) return false;
      const probing = state.current?.probe() ?? false;
      if (probing) state.active?.wake();
      return probing;
    },
    retire: () => state.current?.retire(),
    silentSince: (since) => state.current?.silentSince(since) ?? false,
    silentFor: (windowMs) => state.current?.silentFor(windowMs) ?? true,
    suspend: () => {
      suspended = true;
      hold();
      state.current?.suspend();
      // A socket parked on `desktop-gone` has no session; the background ends it too.
      closeParked(state, CLOSE_NORMAL, 'background');
    },
    get suspended() {
      return suspended;
    },
    open: async (target, sink) => {
      // No socket while the page is hidden or suspended; the wake that brings it back (or an abort) ends the hold.
      while (away() && !deps.signal?.aborted) await hold();
      if (deps.signal?.aborted) throw new Error('aborted');
      deps.dialing?.();
      return new Promise<TransportWriter>((resolve, reject) => {
        const reuse = state.parked;
        state.parked = null;
        const url = deps.socketUrl(target);
        const ws = reuse?.ws ?? deps.createSocket(url);
        ws.binaryType = 'arraybuffer';
        new RelaySession({ state, deps, ws, url, pairing: deps.pairing(target), reuse, sink, resolve, reject });
      });
    },
  };
}
