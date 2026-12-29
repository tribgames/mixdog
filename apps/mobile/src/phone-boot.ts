// The relay web app's connection to the PC, on `phone-client`. Credentials and registration run before the dial, the
// protocol client carries everything after it, and the connection indicator (`data-mixdog-remote-connection` / `-phase`, read by the
// banner and the gates) is driven from the client's status.
import { ladderDelay, type ProtocolClient, type SessionFold } from '../../../packages/protocol-client/src/index.ts';
import { earlyUiT } from '../../desktop/src/renderer/early-ui-i18n.ts';
import { provideConnectionHold } from '../../desktop/src/renderer/connection-hold.ts';
import { runIdleReclaim } from '../../desktop/src/renderer/idle-reclaim.ts';
import { deviceTakenMessage } from '../../desktop/src/renderer/remote-pairing-recovery.ts';
import {
  REMOTE_CONNECTION_READY_EVENT,
  REMOTE_WAKE_EVENT,
  beginRemoteConnectionTimeline,
  markRemoteDesktopOffline,
  markRemoteLegLost,
  remoteConnectionInterruptedError,
  reportRemoteConnectionIssue,
  setRemoteConnectionPhase,
  setRemoteConnectionState,
  setRemoteRedialAt,
} from '../../desktop/src/renderer/remote-connection-state.ts';
import { connectionTimeline, type ConnectionTimeline } from '../../desktop/src/renderer/remote-connection-timeline.ts';
import { setRemoteHostName, setRemoteHostOpenAccess } from '../../desktop/src/renderer/remote-host-access-state.ts';
import { notifyMediaSessionChanged } from '../../desktop/src/renderer/remote-media-session-state.ts';
import { publishHeldKey, publishMediaKey, revokeMediaKey } from '../../desktop/src/renderer/remote-media-lane.ts';
import { currentDeviceId, savePcName } from '../../desktop/src/renderer/remote-saved-pcs.ts';
import type { SendLink } from '../../desktop/src/renderer/remote-shim-call-watch.ts';
import { heldMediaKey, pairingScope } from '../../desktop/src/renderer/remote-stored-view-vault.ts';
import {
  NATIVE_BACKGROUND_EVENT,
  NATIVE_FOREGROUND_EVENT,
  NATIVE_NETWORK_CHANGE_EVENT,
  nativeAppInfo,
} from '../../desktop/src/shared/native-app.ts';
import { readRelayPayloadRejection } from '../../desktop/src/shared/remote-payload-limit.ts';
import {
  REMOTE_SECURE_CHANNEL_READY_EVENT,
  type RemoteShimContext,
} from '../../desktop/src/renderer/remote-shim-state.ts';
import { OFFLINE_LIST_MARK } from './open-host.ts';
import { connectPhone, type PhoneClient } from './phone-client.ts';
import { peerFlagsOf } from './phone-capabilities.ts';
import { createLaneFeeds, type LaneFeeds } from './phone-lanes.ts';
import { terminalOfClose, type PhoneConnection, type ReloadReason } from './phone-status.ts';
import { createViewManager, type ViewManager } from './phone-view.ts';
import type { CloseInfo, RelaySocket } from './relay-connector.ts';
import { WAKE_TRAFFIC_PROOF_MS, closeCategory } from './relay-session.ts';

/** A plain browser tab keeps its socket across a quick tab switch; installed apps and native background events suspend at
 *  once, or, while a send is pending, when that send ends: within this bound either way. */
export const BACKGROUND_GRACE_MS = 30_000;

function isInstalledAppSurface(): boolean {
  if (nativeAppInfo()) return true;
  if (typeof window !== 'undefined' && window.matchMedia?.('(display-mode: standalone)').matches === true) return true;
  return typeof navigator !== 'undefined' && (navigator as Navigator & { standalone?: boolean }).standalone === true;
}

export interface PhoneEnv {
  readonly version: string;
  readonly build?: string;
  createSocket(url: string): RelaySocket;
  /** Installed app with a credential: only then is a hidden page released from the relay (a plain tab keeps its socket). */
  suspendApplies(): boolean;
  /** The sessions whose visualize panel the page shows. */
  visualizePanels(): readonly string[];
  readonly webrtc?: Parameters<typeof connectPhone>[0]['webrtc'];
  readonly random?: () => number;
  readonly now?: () => number;
  /** Times the connection's waits; the page's own recorder (a phone's, else none) when absent. */
  readonly timeline?: ConnectionTimeline;
  /** Recover from a core initialize refusal, or a challenge that withheld the device-key offer, without touching the saved pairing.
   *  `serverVersion`: the version of the PC that refused this one. */
  updateRequired(reason: ReloadReason, serverVersion?: string): void;
}

export interface PhoneBoot {
  /** Dials (once): credentials, registration, the client. Resolves when the client is up and its view is being attached. */
  start(): Promise<PhoneClient>;
  client(): ProtocolClient<SessionFold> | undefined;
  /** Called with the client that is up and with every client that replaces it (a re-pairing dials a new one); returns the unsubscribe. */
  onClient(listener: (client: ProtocolClient<SessionFold>) => void): () => void;
  onCatchUp(listener: (holding: boolean, threadId?: string) => void): () => void;
  onPairingReset(listener: () => void): () => void;
  resetPairing(): void;
  /** Resolves when the connection that is up has attached the app feed and the open threads. */
  synced(): Promise<void>;
  /** Resolves when the connection that is up has attached the app feed (the conversation list needs no more). */
  appSynced(): Promise<void>;
  setVisibleSessions(threadIds: readonly string[]): Promise<boolean>;
  /** The page or the shown threads changed. */
  refreshScreen(): void;
  useLanes(lanes: Iterable<string>): void;
  declareLane(lane: string, feedIds: readonly string[]): void;
  readonly link: PhoneClient['link'] | undefined;
  /** The wake probe: what an overdue or silent call asks of the connection. */
  wakeProbe(): void;
  /** Nothing has arrived since `since` and no probe is out. */
  silentSince(since: number): boolean;
  /** What a send made now waits for its answer over: the page in front (visible, not frozen, not suspended) and this pairing's
   *  link ready. A pairing change, the end of this pairing's client, or a refusal of this app's version ends it. */
  sendLink(): SendLink;
  /** Whether a relay leg carries the session: while the next one is dialed, no answer can arrive. */
  readonly leg: Pick<SendLink, 'live' | 'onChange'>;
}

const REGISTRATION_REFUSED = new Set([401, 403, 409]);

interface ForegroundGate {
  hidden(): boolean;
  release(): void;
  pause(ms: number): Promise<void>;
  untilForeground(assertCurrent: () => void): Promise<void>;
}

/** Coordinates waits before the first socket: every wait releases on foreground wake or pairing reset, and never finishes while hidden or suspended. */
function createForegroundGate(isSuspended: () => boolean): ForegroundGate {
  const holders = new Set<() => void>();
  const hidden = (): boolean => document.visibilityState === 'hidden';
  return {
    hidden,
    release: () => {
      const all = [...holders];
      holders.clear();
      for (const release of all) release();
    },
    pause: (ms: number) =>
      new Promise((done) => {
        const finish = (): void => {
          clearTimeout(timer);
          holders.delete(finish);
          done();
        };
        const timer = setTimeout(() => {
          if (!hidden() && !isSuspended()) finish();
        }, ms);
        holders.add(finish);
      }),
    untilForeground: async (assertCurrent: () => void) => {
      // Rule B: no socket opens while the page is hidden or suspended.
      while (isSuspended() || hidden()) {
        await new Promise<void>((release) => holders.add(release));
        assertCurrent();
      }
    },
  };
}

async function registerClient(
  ctx: RemoteShimContext,
  gate: ForegroundGate,
  random: () => number,
  assertCurrent: () => void
): Promise<void> {
  for (let attempt = 0; ; attempt++) {
    assertCurrent();
    try {
      await ctx.ensureClientRegistration();
      return;
    } catch (error) {
      assertCurrent();
      const status = (error as { status?: number } | null)?.status;
      reportRemoteConnectionIssue('registration-failed', error, status);
      // This credential was revoked or its slot is gone: only a new approval fixes it. Anything else retries.
      if (status !== undefined && REGISTRATION_REFUSED.has(status)) {
        ctx.resetApprovalAndAsk(earlyUiT('Your PC disconnected this device.'));
        throw error;
      }
      const delay = ladderDelay(attempt, random());
      setRemoteRedialAt(Date.now() + delay);
      await gate.pause(delay);
      setRemoteRedialAt(null);
      assertCurrent();
      await gate.untilForeground(assertCurrent);
    }
  }
}

function applyReadyHello(
  ctx: RemoteShimContext,
  hello: Readonly<Record<string, unknown>>,
  media?: { sid: string; key: CryptoKey }
): void {
  if (media) {
    ctx.mediaSid = media.sid;
    publishMediaKey(media.sid, media.key, { base: ctx.serverBase || location.origin, token: ctx.currentToken });
    if (ctx.e2eePairing && ctx.deviceId) {
      const scope = pairingScope({ serverBase: ctx.serverBase, deviceId: ctx.deviceId, ...ctx.e2eePairing });
      heldMediaKey(ctx.deviceId.toLowerCase(), scope).then(
        (held) => held && publishHeldKey(media.sid, held),
        // Nothing is kept.
        () => undefined
      );
    }
  }
  ctx.limits.learnRoutingCaps(hello);
  setRemoteHostOpenAccess(hello.remoteOpenAccess === 1);
  if (typeof hello.hostName === 'string') {
    setRemoteHostName(hello.hostName);
    savePcName(currentDeviceId(), hello.hostName);
  }
}

/** A socket end as the connection timeline names it: the category of a reason this page gave, else the code (a reason can
 *  carry feed ids or error text). */
function closeLabel(code: number, reason: string, info: CloseInfo): string {
  const category = info.remote ? 'other' : closeCategory(reason);
  return category === 'other' ? `close ${code}` : category;
}

/** Deduplicates wake-triggered feed verification checks and triggers leg recovery when the core cannot confirm feeds.
 *  `checking`: a check is under way (one asked for meanwhile follows it). */
function createWakeVerifier(
  getView: () => ViewManager | undefined,
  getLanes: () => LaneFeeds | undefined,
  onRecover: () => void,
  onConfirmed: (threadId?: string) => void
): { wakeView(hint?: boolean): void; checking(): boolean; invalidate(): void } {
  let wakeCheck: { hinted: boolean } | undefined;
  const wakeView = (hint = false): void => {
    const waking = getView();
    if (!waking) return;
    if (wakeCheck) {
      wakeCheck.hinted ||= hint;
      return;
    }
    const check = { hinted: false };
    wakeCheck = check;
    let recovering = false;
    const recover = (): void => {
      if (getView() !== waking || wakeCheck !== check) return;
      recovering = true;
      onRecover();
    };
    const confirmed = (id?: string): void => {
      if (getView() === waking && wakeCheck === check && !check.hinted) onConfirmed(id);
    };
    void waking
      .wake(getLanes()?.expected(), confirmed, confirmed)
      .then((confirmed) => {
        if (!confirmed) recover();
      }, recover)
      .finally(() => {
        if (wakeCheck !== check) return;
        wakeCheck = undefined;
        if (check.hinted && !recovering) wakeView();
      });
  };
  return {
    wakeView,
    checking: () => wakeCheck !== undefined,
    invalidate() {
      wakeCheck = undefined;
    },
  };
}

/** Whether the app opened this page with {@link OFFLINE_LIST_MARK}; the mark is taken off the address so a reload is a plain open. */
function takeOfflineListMark(): boolean {
  if (typeof location === 'undefined' || location.hash !== OFFLINE_LIST_MARK) return false;
  try {
    history.replaceState(history.state, '', `${location.pathname}${location.search}`);
  } catch {
    /* the mark is already held */
  }
  return true;
}

export function bootPhone(ctx: RemoteShimContext, env: PhoneEnv): PhoneBoot {
  const random = env.random ?? Math.random;
  // The app's launch opened this PC by itself with others saved: the relay's word that it is not connected, before any
  // connection, shows the app's PC list instead of a wait for it.
  let listIfOffline = takeOfflineListMark();
  if (listIfOffline && nativeAppInfo()?.call) {
    ctx.pcList = {
      open: () =>
        void nativeAppInfo()
          ?.call?.('openHostPicker')
          .catch(() => undefined),
      keepAcrossReload: () =>
        history.replaceState(history.state, '', `${location.pathname}${location.search}${OFFLINE_LIST_MARK}`),
    };
  }
  // The connection's one fault boundary toward whichever recorder it is given: nothing a recorder does reaches the connection.
  const note = (event: (timeline: ConnectionTimeline) => void): void => {
    try {
      const timeline = env.timeline ?? connectionTimeline();
      if (timeline) event(timeline);
    } catch {
      /* the timing is lost, the connection is not */
    }
  };
  let phone: PhoneClient | undefined;
  // The link of a first connection still being dialed: the page lifecycle reaches it before `phone` exists.
  let dialLink: PhoneClient['link'] | undefined;
  const currentLink = (): PhoneClient['link'] | undefined => phone?.link ?? dialLink;
  let starting: Promise<PhoneClient> | undefined;
  let view: ViewManager | undefined;
  let lanes: LaneFeeds | undefined;
  let pendingLanes: Iterable<string> = [];
  const declaredLanes = new Map<string, readonly string[]>();
  const clientListeners = new Set<(client: ProtocolClient<SessionFold>) => void>();
  const catchUpListeners = new Set<(holding: boolean, threadId?: string) => void>();
  let catchingUp = false;
  const catchUp = (pending: boolean, id?: string): void => {
    if (!pending && !catchingUp) return;
    if (id === undefined) catchingUp = pending;
    for (const listener of [...catchUpListeners]) listener(pending, id);
  };
  const pairingResetListeners = new Set<() => void>();
  let pairingGeneration = 0;
  // The pairing whose credential exists with the page in front: no wait is timed before it, so the user's approval never is.
  let credentialedGeneration = -1;
  const credentialed = (): boolean => credentialedGeneration === pairingGeneration;
  // The threads the page itself asked for (`setVisibleSessions`), kept across client replacement and apart from what storage restored.
  let explicitSelection: readonly string[] = [];
  let dial: AbortController | undefined;
  let versionRefused = false;
  const gate = createForegroundGate(() => ctx.backgroundSuspended);
  // Told whenever what a send's answer needs changes (`sendLink`): the page's visibility, freezing and suspension, the link, the
  // pairing, a refused version.
  const sendLinkListeners = new Set<() => void>();
  const sendLinkChanged = (): void => {
    for (const listener of [...sendLinkListeners]) listener();
  };
  const followSendLink = (listener: () => void): (() => void) => {
    sendLinkListeners.add(listener);
    return () => void sendLinkListeners.delete(listener);
  };
  // The session goes on while no leg carries it: no answer can come until the next one does.
  let legLost = false;
  const setLegLost = (lost: boolean): void => {
    markRemoteLegLost(lost);
    if (legLost === lost) return;
    legLost = lost;
    sendLinkChanged();
  };
  let graceTimer: ReturnType<typeof setTimeout> | undefined;
  let suspendWhenIdle = false;
  const pendingSends = new Set<AbortSignal>();
  const clearBackgroundWait = (): void => {
    clearTimeout(graceTimer);
    graceTimer = undefined;
    suspendWhenIdle = false;
  };
  // Whether a media session was published before: the next one replaces it.
  let mediaPublished = false;
  const clearMedia = (): void => {
    if (ctx.mediaSid) revokeMediaKey(ctx.mediaSid);
    ctx.mediaSid = null;
  };
  const resetPairing = (): void => {
    pairingGeneration++;
    invalidate();
    catchingUp = false;
    clearBackgroundWait();
    pendingSends.clear();
    note((t) => t.end('pairing reset'));
    clearMedia();
    dial?.abort();
    dialLink = undefined;
    gate.release();
    starting = undefined;
    view?.stop();
    view = undefined;
    lanes?.stop();
    lanes = undefined;
    const retired = phone;
    phone = undefined;
    for (const listener of pairingResetListeners) listener();
    legLost = false;
    sendLinkChanged();
    void retired?.client.close();
  };
  let background = false;
  // A page that was away, or whose connection ended, resyncs on its next wake, and only once the relay
  // has answered that wake's probe (a leg that does not answer is replaced by a connection that syncs on its own).
  let resyncOnWake = false;
  let resyncAfterProbe = false;

  const onConnection = (next: PhoneConnection): void => {
    setLegLost(false);
    switch (next.state) {
      case 'connecting':
      case 'reconnecting':
        invalidate();
        catchingUp = false;
        // No connection is ready, and until a host's challenge says otherwise there is no host to read capabilities from.
        ctx.connectionReady = false;
        ctx.peerBrowserWebrtc = 0;
        ctx.peerBrowserFit = null;
        ctx.peerBrowserInputOrder = false;
        setRemoteConnectionState(next.state);
        return;
      case 'connected':
        note((t) => t.initialized());
        // A new leg is unknown to the PC until the screen reporter tells it; each connection states its visibility once.
        background = gate.hidden();
        if (phone && (background || wasHidden || wasFrozen)) catchUp(true);
        resyncOnWake = catchingUp;
        ctx.connectionReady = true;
        // Connection history is recorded at once, so a first connection that dies before its first sync completes still
        // makes its replacement a reconnection; the notice is told after that replacement syncs (onSynced).
        ctx.pendingReconnectNotification = ctx.everConnected;
        ctx.everConnected = true;
        setRemoteConnectionPhase('sync');
        setRemoteConnectionState('syncing');
        if (!ctx.everPaired) {
          ctx.everPaired = true;
          try {
            localStorage.setItem(ctx.pairingKeys.paired, '1');
          } catch {
            /* no storage */
          }
        }
        if (!ctx.approvalVerificationInFlight) document.getElementById('mixdog-remote-pairing')?.remove();
        window.dispatchEvent(new Event(REMOTE_SECURE_CHANNEL_READY_EVENT));
        return;
      case 'pairing-lost':
        ctx.connectionReady = false;
        note((t) => t.end(next.taken ? 'device taken' : 'pairing lost'));
        ctx.resetApprovalAndAsk(next.taken ? deviceTakenMessage() : earlyUiT('Your PC disconnected this device.'));
        return;
      case 'update-required':
        ctx.connectionReady = false;
        versionRefused = true;
        note((t) => t.end('update required'));
        sendLinkChanged();
        env.updateRequired(next.reason, next.serverVersion);
        return;
      case 'closed':
        ctx.connectionReady = false;
        note((t) => t.end('closed'));
    }
  };

  let gapGeneration: number | undefined;
  // A relay pong permits the check; only the core's answer can establish that the feeds need no recovery.
  const {
    wakeView,
    checking: feedCheckUnderWay,
    invalidate,
  } = createWakeVerifier(
    () => view,
    () => lanes,
    () => {
      gapGeneration = pairingGeneration;
      // A missed feed is not repaired by reattaching only the app and thread feeds. Replace the leg so every wanted feed
      // is reattached once, with its own cursor, and no late attach can replace the recovered subscription.
      phone?.link.retire();
    },
    (id) => {
      if (wasHidden || wasFrozen) return;
      catchUp(false, id);
      if (id === undefined) note((t) => t.synced());
    }
  );

  const onSynced = (): void => {
    note((t) => t.synced());
    ctx.restoredVisibleSessionIds = [];
    setRemoteConnectionState('connected');
    window.dispatchEvent(new Event(REMOTE_CONNECTION_READY_EVENT));
    phone?.screen?.synced();
    if (gapGeneration === pairingGeneration) {
      gapGeneration = undefined;
      window.dispatchEvent(new Event('mixdog:remote-state-gap'));
    }
    // Terminal panes can hold PTY ids from the connection that died: told only after the replacement settled.
    if (ctx.pendingReconnectNotification) {
      ctx.pendingReconnectNotification = false;
      window.dispatchEvent(new Event('mixdog:remote-reconnected'));
    }
  };

  /** A socket that ends now is followed by a redial the user waits in front of. */
  const redialInFront = (): boolean => inFront() && credentialed() && !versionRefused;

  const run = async (): Promise<PhoneClient> => {
    const generation = pairingGeneration;
    const assertCurrent = (): void => {
      if (generation !== pairingGeneration) throw remoteConnectionInterruptedError();
    };
    const controller = new AbortController();
    dial = controller;
    const held = Boolean(ctx.token && ctx.e2eePairing);
    await ctx.waitForCredential();
    assertCurrent();
    await gate.untilForeground(assertCurrent);
    credentialedGeneration = generation;
    note((t) => t.begin(held && ctx.everPaired && !ctx.approvalVerificationInFlight ? 'cold' : 'pairing'));
    await registerClient(ctx, gate, random, assertCurrent);
    assertCurrent();
    // A registration that finished after the background grace opens no socket until the page is back.
    await gate.untilForeground(assertCurrent);
    setRemoteConnectionPhase('websocket');
    const connected = await connectPhone({
      deviceId: ctx.deviceId,
      version: env.version,
      ...(env.build ? { build: env.build } : {}),
      pairing: () => {
        if (!ctx.e2eePairing) throw remoteConnectionInterruptedError();
        return ctx.e2eePairing;
      },
      // Kept in this pairing's durable record and gone with it; its private half never leaves the store. With device keys off the
      // phone is given neither: it presents no key and refuses no challenge for want of the offer, as 1.5.5.
      ...(ctx.deviceKeys ? { deviceKey: () => ctx.deviceKey(), deviceKeysOffered: () => ctx.deviceKeysOffered() } : {}),
      socketUrl: () => ctx.wsUrl(),
      // Called only when the connector parked no socket to take over: the open that is starting is a new dial. One that
      // cannot make its socket has none to report a close: it ends here, and its error goes on as it was.
      createSocket: (url) => {
        if (generation === pairingGeneration) note((t) => t.created());
        try {
          return env.createSocket(url);
        } catch (error) {
          if (generation === pairingGeneration) note((t) => t.closed('open failed', redialInFront()));
          throw error;
        }
      },
      visible: () => !gate.hidden(),
      linked: (link) => {
        if (generation === pairingGeneration) dialLink = link;
      },
      ...(env.webrtc ? { webrtc: env.webrtc } : {}),
      ...(env.now ? { now: env.now } : {}),
      random,
      signal: controller.signal,
      onConnection: (state) => {
        if (generation === pairingGeneration) onConnection(state);
      },
      onClose: (code, reason, info) => {
        if (generation !== pairingGeneration) return;
        clearMedia();
        resyncOnWake = true;
        resyncAfterProbe = false;
        ctx.limits.resetLearnedCaps();
        if (info.remote && !phone?.link.suspended) reportRemoteConnectionIssue('websocket-closed', undefined, code);
        note((t) =>
          t.closed(closeLabel(code, reason, info), redialInFront() && !terminalOfClose(code, reason, ctx.deviceKeys))
        );
      },
      dialing: () => {
        setRemoteRedialAt(null);
        setRemoteConnectionPhase('websocket');
        if (generation === pairingGeneration) note((t) => t.dialing());
      },
      redialIn: (ms) => {
        if (generation === pairingGeneration) setRemoteRedialAt(Date.now() + ms);
      },
      encrypting: () => {
        setRemoteConnectionPhase('encryption');
        if (generation === pairingGeneration) note((t) => t.encrypting());
      },
      unresponsive: () => reportRemoteConnectionIssue('heartbeat-timeout'),
      probeAnswered: () => {
        if (generation !== pairingGeneration) return;
        // A later probe (a silent or overdue call's) answered while the check runs is no end of the wait.
        note((t) => t.probeAnswered(resyncAfterProbe || feedCheckUnderWay()));
        if (!resyncAfterProbe) return;
        resyncAfterProbe = false;
        wakeView();
      },
      desktopOffline: () => {
        if (generation !== pairingGeneration) return;
        markRemoteDesktopOffline();
        if (!listIfOffline || ctx.everConnected) return;
        listIfOffline = false;
        ctx.pcList?.open();
      },
      resyncHint: (word) => {
        if (generation !== pairingGeneration) return;
        // A `frame-too-large` notice carries the ceiling the relay enforces: learned, and told to the user.
        const rejected = readRelayPayloadRejection(word, false);
        if (rejected) ctx.limits.applyRelayPayloadRejection(rejected);
        wakeView(true);
      },
      // A leg can be replaced in front, even midway through releasing the previous leg's threads.
      kept: () => {
        if (generation !== pairingGeneration) return;
        holdSessions();
        setLegLost(true);
      },
      resumed: () => {
        if (generation !== pairingGeneration) return;
        setLegLost(false);
        resyncOnWake = wasHidden || wasFrozen;
        resyncAfterProbe = false;
        ctx.connectionReady = true;
        setRemoteConnectionState('connected');
        invalidate();
        if (!resyncOnWake) wakeView();
        sendLinkChanged();
      },
      ready: (hello, media) => {
        if (generation !== pairingGeneration) return;
        const replaced = media !== undefined && mediaPublished;
        applyReadyHello(ctx, hello, media);
        if (media) mediaPublished = true;
        // Lane URLs name the session they were made on: mounted previews resolve theirs again.
        if (replaced) notifyMediaSessionChanged();
        note((t) => t.ready());
      },
      screen: {
        active: () => !background,
        threads: () => ctx.lastScreenSessionIds,
        browserId: () => ctx.browserId,
        visualizePanels: () => env.visualizePanels(),
      },
    });
    if (generation !== pairingGeneration) {
      await connected.client.close();
      assertCurrent();
    }
    phone = connected;
    dialLink = undefined;
    const applyFlags = (): void => void Object.assign(ctx, peerFlagsOf(connected.client.server.capabilities));
    applyFlags();
    connected.client.on((event) => {
      if (event.type === 'status' && event.status.state === 'ready') applyFlags();
    });
    connected.client.on((event) => {
      if (event.type === 'status') sendLinkChanged();
    });
    sendLinkChanged();
    view = createViewManager(connected.client, {
      restored: ctx.restoredVisibleSessionIds,
      // What the last visit left is only restored; the page's own selection survives the replacement of its client (a re-pairing).
      wanted: explicitSelection,
      onSynced,
      syncing: () => setRemoteConnectionState('syncing'),
      error: (error) => {
        reportRemoteConnectionIssue('sync-failed', error);
        console.warn('[mixdog-remote] view synchronization failed; retrying', error);
      },
      recycle: () => connected.link.retire(),
      gone: (threadId) => ctx.sessionGone(threadId),
      probe: () => probe(),
      silentSince: (since) => connected.link.silentSince(since),
    });
    lanes = createLaneFeeds(connected.client, {
      redraw: () => {
        if (generation === pairingGeneration) window.dispatchEvent(new Event('mixdog:remote-terminal-gap'));
      },
      retire: () => connected.link.retire(),
    });
    for (const [lane, feeds] of declaredLanes) lanes.declare(lane, feeds);
    lanes.use(pendingLanes);
    // Each client the page dials (a re-pairing makes a new one in the same page) is handed to whoever reads its events.
    for (const listener of [...clientListeners]) listener(connected.client);
    if ((wasHidden || wasFrozen) && (ctx.restoredVisibleSessionIds.length || explicitSelection.length)) holdSessions();
    return connected;
  };

  const start = (): Promise<PhoneClient> => {
    // A page the OS put in the background holds no connection until it is back.
    if (!starting && ctx.backgroundSuspended) return Promise.reject(remoteConnectionInterruptedError());
    if (!starting) {
      const attempt = run();
      starting = attempt;
      void attempt.catch(() => {
        if (starting === attempt && !versionRefused) starting = undefined;
      });
    }
    return starting;
  };

  const readyView = async (): Promise<ViewManager> => {
    await start();
    if (!view) throw remoteConnectionInterruptedError();
    return view;
  };

  let frozen = false;
  let wasFrozen = false;
  let wasHidden = false;
  const inFront = (): boolean => !gate.hidden() && !frozen && !ctx.backgroundSuspended;
  // Before the first connection the redial wait (up to 60 s) and a suspension are the link's: a wake releases both.
  const wakeDial = (options: Parameters<PhoneClient['link']['wake']>[0]): void => {
    dialLink?.wake(options);
    gate.release();
    void start().catch(() => undefined);
  };
  const suspend = (): void => {
    clearBackgroundWait();
    if (!env.suspendApplies() || ctx.backgroundSuspended) return;
    setRemoteConnectionPhase('background');
    ctx.backgroundSuspended = true;
    resyncOnWake = true;
    setRemoteConnectionState('connecting');
    note((t) => t.released());
    currentLink()?.suspend();
    sendLinkChanged();
  };
  const armBackgroundGrace = (): void => {
    if (graceTimer !== undefined) return;
    graceTimer = setTimeout(() => {
      graceTimer = undefined;
      if (suspendWhenIdle || gate.hidden()) suspend();
    }, BACKGROUND_GRACE_MS);
  };
  const holdSessions = (): void => {
    invalidate();
    resyncAfterProbe = false;
    resyncOnWake = true;
    if (phone?.client.status.state === 'ready') catchUp(true);
  };
  const enterBackground = (immediate: boolean): void => {
    const leaving = !wasHidden;
    wasHidden = true;
    holdSessions();
    currentLink()?.hidden();
    note((t) => t.away('background'));
    // The phone's idle window: the renderer's recomputable caches drop once per stay in the background.
    if (leaving) runIdleReclaim();
    if (!env.suspendApplies() || ctx.backgroundSuspended) return;
    if (!background) {
      background = true;
      phone?.screen?.refresh();
    }
    if (immediate || isInstalledAppSurface()) {
      if (pendingSends.size === 0) {
        suspend();
        return;
      }
      suspendWhenIdle = true;
      armBackgroundGrace();
      return;
    }
    armBackgroundGrace();
  };
  const suspendImmediately = (): void => enterBackground(true);
  const beginBackgroundGrace = (): void => enterBackground(false);
  const probe = (): void => {
    if (versionRefused || !inFront()) return;
    phone?.link.probe();
  };
  const recycleForNetworkChange = (): void => {
    if (versionRefused || !inFront()) return;
    resyncOnWake = true;
    if (credentialed()) note((t) => t.begin('redial', 'network changed'));
    if (!phone) {
      wakeDial({ force: true, recycle: 'network changed' });
      return;
    }
    phone.link.wake({ force: true, recycle: 'network changed' });
  };
  const wake = (event?: Event): void => {
    if (versionRefused) return;
    if (event?.type === 'resume') frozen = false;
    if (event?.type !== NATIVE_FOREGROUND_EVENT && gate.hidden()) {
      beginBackgroundGrace();
      return;
    }
    // The network coming back is not a return to front: a suspension that waits for a pending send still follows it.
    if (suspendWhenIdle && event?.type === 'online') return;
    if (frozen) return;
    const wasAway = background || ctx.backgroundSuspended || wasFrozen || wasHidden;
    if (wasAway) invalidate();
    if (event?.type === 'focus' && !wasAway) {
      if (!phone?.link.silentFor(WAKE_TRAFFIC_PROOF_MS)) return;
      const probing = phone.link.probe();
      if (!probing) resyncOnWake = true;
      else if (resyncOnWake) {
        resyncOnWake = false;
        resyncAfterProbe = true;
      }
      return;
    }
    clearBackgroundWait();
    // Recycle straight away only if the socket was actually suspended, or the page was frozen with no held send/dictation; otherwise probe.
    const recycle = ctx.backgroundSuspended || (wasFrozen && pendingSends.size === 0) ? 'wake recycle' : undefined;
    wasFrozen = false;
    wasHidden = false;
    if (background) {
      background = false;
      phone?.screen?.refresh();
    }
    if (ctx.backgroundSuspended) beginRemoteConnectionTimeline('wake');
    ctx.backgroundSuspended = false;
    sendLinkChanged();
    const force = event?.type === 'online' || event?.type === REMOTE_WAKE_EVENT;
    if (credentialed()) {
      if (wasAway) note((t) => t.begin('return'));
      else if (force && !ctx.connectionReady)
        note((t) => t.begin('redial', event?.type === REMOTE_WAKE_EVENT ? 'manual retry' : 'online'));
    }
    const wakeOptions = recycle ? { force, recycle } : { force };
    if (!phone) {
      wakeDial(wakeOptions);
      return;
    }
    const probing = phone.link.wake(wakeOptions);
    if (!probing) resyncOnWake = true;
    else if (resyncOnWake || force) {
      resyncOnWake = false;
      resyncAfterProbe = true;
    }
  };
  document.addEventListener('freeze', () => {
    frozen = true;
    wasFrozen = true;
    holdSessions();
    note((t) => t.away('frozen'));
    sendLinkChanged();
  });
  document.addEventListener('visibilitychange', wake);
  document.addEventListener('visibilitychange', sendLinkChanged);
  document.addEventListener('resume', wake);
  document.addEventListener('resume', sendLinkChanged);
  window.addEventListener('online', wake);
  window.addEventListener('focus', wake);
  window.addEventListener('pageshow', wake);
  window.addEventListener('pagehide', suspendImmediately);
  window.addEventListener(NATIVE_BACKGROUND_EVENT, suspendImmediately);
  window.addEventListener(NATIVE_FOREGROUND_EVENT, wake);
  window.addEventListener(NATIVE_NETWORK_CHANGE_EVENT, recycleForNetworkChange);
  // Tapping the disconnect overlay runs the same recovery a wake does.
  window.addEventListener(REMOTE_WAKE_EVENT, wake);

  const sendLink = (): SendLink => {
    const generation = pairingGeneration;
    return {
      present: inFront,
      live: () => inFront() && !legLost && generation === pairingGeneration && phone?.client.status.state === 'ready',
      ended: () => generation !== pairingGeneration || versionRefused || phone?.client.status.state === 'closed',
      onChange: followSendLink,
      pending: (over) => {
        if (over.aborted || generation !== pairingGeneration || pendingSends.has(over)) return;
        pendingSends.add(over);
        over.addEventListener(
          'abort',
          () => {
            if (!pendingSends.delete(over)) return;
            if (suspendWhenIdle && pendingSends.size === 0) suspend();
          },
          { once: true }
        );
      },
    };
  };
  provideConnectionHold((over) => sendLink().pending?.(over));

  return {
    start,
    wakeProbe: () => probe(),
    silentSince: (since: number): boolean => phone?.link.silentSince(since) ?? false,
    sendLink,
    leg: {
      live: () => !legLost,
      onChange: followSendLink,
    },
    client: () => phone?.client,
    onCatchUp: (listener) => {
      catchUpListeners.add(listener);
      return () => void catchUpListeners.delete(listener);
    },
    onClient: (listener) => {
      clientListeners.add(listener);
      if (phone) listener(phone.client);
      return () => void clientListeners.delete(listener);
    },
    onPairingReset: (listener) => {
      pairingResetListeners.add(listener);
      return () => void pairingResetListeners.delete(listener);
    },
    resetPairing,
    synced: async () => {
      await (await readyView()).synced();
    },
    appSynced: async () => {
      await (await readyView()).appSynced();
    },
    setVisibleSessions: async (threadIds) => {
      explicitSelection = [...threadIds];
      return (await readyView()).set(threadIds);
    },
    refreshScreen: () => phone?.screen?.refresh(),
    useLanes: (set) => {
      pendingLanes = [...set];
      lanes?.use(pendingLanes);
    },
    declareLane: (lane, feedIds) => {
      declaredLanes.set(lane, feedIds);
      lanes?.declare(lane, feedIds);
    },
    get link() {
      return currentLink();
    },
  };
}
