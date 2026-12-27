import type {
  DesktopAgentPoolRow,
  DesktopApi,
  DesktopBrowserImportProgress,
  DesktopBrowserOpenRequest,
  DesktopRemoteBrowserStreamFrame,
  DesktopRemoteBrowserTab,
  DesktopLspDiagnosticEvent,
  DesktopLspStatusEvent,
  DesktopSessionSummary,
  DesktopUpdaterState,
  SessionSnapshot,
} from '../shared/contract';
import type { BrowserApprovalAnswer } from './browser-approval-protocol';
import type { ReleaseOffer } from './remote-pairing-recovery';
import type { RelayE2EEChannel, RelayE2EEDeviceKey, RelayE2EEPairingMaterial } from '../shared/remote-e2ee';
import type { RemoteWebrtcDesktopSignal } from '../shared/remote-webrtc';
import type { ActivityRailPinsState } from '../shared/activity-rail-pins';
import type { ProviderModelsChange } from '../shared/provider-models';
import type { DesktopNotice } from '../shared/desktop-notice';
import type { SettingsChange } from '../shared/settings-changed';
import type { SetupOpenRequest } from '../shared/setup-open-request';
import type { OrchestrationModeChange } from '../shared/orchestration-mode';
import type { DesktopVisualizeEvent } from '../shared/visualize';
import type { DesktopTerminalRunRequest } from '../shared/terminal-command';
import { createKeyedListDeltaDecoder } from '../shared/list-delta';
import { RELAY_DEVICE_KEYS } from '../shared/remote-device-keys';
import { createRemoteCatalog } from '../shared/remote-catalog';
import { createRemoteRosterCache } from '../shared/remote-roster-cache';
import { createRemoteViewBaselineCache } from '../shared/remote-view-baseline';
import { createSnapshotDeltaDecoder } from '../main/state-delta';
import { newBrowserId } from './remote-browser-identity';
import { createCompactTranscriptExpander } from './remote-compact-frames';
import { REMOTE_CONNECTION_READY_EVENT, reportRemoteConnectionIssue } from './remote-connection-state';
import { clearForgottenPcs } from './remote-forgotten-pcs';
import {
  REMOTE_PAIRING_STORAGE_KEYS,
  canReuseStoredRemoteClientRegistration,
  clearStoredRemotePairing,
  migrateLegacyRemotePairing,
  normalizeRemoteRelayOrigin,
  readRemoteDeviceId,
  remotePairingKeys,
  type RemotePairingKeys,
} from './remote-pairing-recovery';
import { createRemotePageCache, type RemotePageCache } from './remote-page-cache';
import { createRemoteTransportMediaClient, type RemoteTransportMediaClient } from './remote-transport-media-client';
import { createRemoteSessionInbox } from './remote-session-inbox';
import type { RemoteStoredView } from './remote-stored-view';
import type { RemoteTransportPeer } from './remote-transport-peer';
import type { SendAttempt, SendLink } from './remote-shim-call-watch';
import { createRelayPayloadLimits, showRemoteToast, type PendingCall } from './remote-shim-payload-limit';
import type { TerminalSizeOwnerEvent } from '../shared/terminal-size-owner';
import type { TerminalActivityEvent } from '../shared/terminal-activity';

export type DesktopBrowserApprovalEvent = Parameters<Parameters<NonNullable<DesktopApi['onBrowserApproval']>>[0]>[0];

interface PendingRemoteBrowserApproval {
  prompt: DesktopBrowserApprovalEvent;
  answer: BrowserApprovalAnswer;
}

export const DEVICE_STORAGE_KEY = REMOTE_PAIRING_STORAGE_KEYS.device;
export const REMOTE_CREDENTIAL_READY_EVENT = 'mixdog:remote-credential-ready';
export { REMOTE_CONNECTION_READY_EVENT };
export const REMOTE_PAIRING_INVALID_EVENT = 'mixdog:remote-pairing-invalid';
/** The E2EE channel to the PC is up (before any view sync). */
export const REMOTE_SECURE_CHANNEL_READY_EVENT = 'mixdog:remote-secure-channel-ready';
export const VISIBLE_SESSIONS_STORAGE_KEY = 'mixdog.remote-visible-sessions';
export const LAST_SESSION_STORAGE_KEY = 'mixdog.desktop-last-session.v1';
export const MAX_RESTORED_VISIBLE_SESSIONS = 8;

/** The connection's mutable state. */
export interface RemoteShimState {
  serverBase: string;
  deviceId: string;
  /** Storage keys of THIS relay origin + device's pairing. */
  pairingKeys: RemotePairingKeys;
  token: string;
  e2eePairing: RelayE2EEPairingMaterial | null;
  browserId: string;
  /** Device keys are on (`RELAY_DEVICE_KEYS`): the page claims under its device key's id and presents that key. */
  deviceKeys: boolean;
  clientRegistered: boolean;
  registrationInFlight: Promise<void> | null;
  socket: WebSocket | null;
  openPromise: Promise<WebSocket> | null;
  openingSocket: WebSocket | null;
  openingStartedAt: number;
  retireConnection: ((code?: number, reason?: string) => void) | null;
  lastVisibleSessionIds: string[];
  restoredVisibleSessionIds: string[];
  lastScreenSessionIds: string[];
  /** The sessions whose visualize panel the page shows (reported with the screen). */
  visualizePanelIds: string[];
  // The set the latest synchronizeViews request named, in flight or complete.
  // Every connection opens with a new request, so a registration of this same
  // set is already being served and never needs another full sync.
  requestedViewSyncKey: string | null;
  everConnected: boolean;
  everPaired: boolean;
  /** This container's id was already in storage when it booted. */
  browserIdStored: boolean;
  retryMs: number;
  nextId: number;
  secureChannel: RelayE2EEChannel | null;
  /** The current session's transport stream, when the handshake negotiated
   *  one; null on a legacy session. */
  transport: RemoteTransportPeer | null;
  /** The transport session's media adapter client (1D), beside `transport`. */
  transportMedia: RemoteTransportMediaClient | null;
  /** Builds it per transport session; tests substitute a fake. */
  createTransportMedia: typeof createRemoteTransportMediaClient;
  connectionReady: boolean;
  peerViewSync: boolean;
  /** The current host advertised `remoteParity` in its challenge: it serves
   *  this release's remote methods. Absent means an older host. */
  peerRemoteParity: boolean;
  /** The current host advertised `nativePush` in its challenge: it serves
   *  `registerNativePush` for the phone app's APNs/FCM token. */
  peerNativePush: boolean;
  /** The current host advertised `browserParity` in its challenge: it serves
   *  the remote browser pane's tabs, history, saved-login fill and profile
   *  import. Absent means an older host: the pane keeps its single stream. */
  peerBrowserParity: boolean;
  /** The current host advertised `browserDrive` in its challenge: it takes the
   *  remote browser pane's `viewport` control. Absent means an older host,
   *  which rejects that control: the pane never sends it. */
  peerBrowserDrive: boolean;
  /** The current host advertised `browserSessionTabs`: a conversation browser's
   *  tabs ride its frames and its tab controls are accepted. */
  peerBrowserSessionTabs: boolean;
  /** The current host advertised `termSizeOwner`: it honors the size-owner
   *  flag on `termResize`. Absent means an older host: never send the 0x0
   *  release or owner heartbeats. */
  peerTermSizeOwner: boolean;
  /** The current host advertised `hostDirectories`: it serves
   *  `listHostDirectories`. Absent means an older host. */
  peerHostDirectories: boolean;
  /** The current host advertised `usageRequests`: it serves
   *  `getUsageRequests`. Absent means an older host. */
  peerUsageRequests: boolean;
  peerProjectRecovery: boolean;
  /** The current host advertised `routeAutoEffort` in its challenge: it takes
   *  `autoEffort` in model selections and `+noauto` automation refs. */
  peerRouteAutoEffort: boolean;
  /** The current host takes `effortAuto` in model selections; one that offers
   *  only `routeAutoEffort` takes the older `autoEffort` key instead. */
  peerRouteEffortAuto: boolean;
  /** The current host advertised `visualize`: it serves the agent visualize
   *  panel's state, tab commands and pane reads. Absent means an older host. */
  peerVisualize: boolean;
  /** The current host advertised `fileDownloads`: it serves the host file
   *  download lane (shared/file-downloads.ts). Absent means an older host. */
  peerFileDownloads: boolean;
  /** The current host advertised `secretInput`: it takes a handoff secret
   *  typed on this device. Absent means an older host. */
  peerSecretInput: boolean;
  /** The current host advertised `browserWebrtc` (shared/remote-webrtc.ts):
   *  its value when it is the version this client speaks, else 0. */
  peerBrowserWebrtc: number;
  /** Whether the current host advertised `browserFit`
   *  (REMOTE_BROWSER_FIT_CAPABILITY); null while no host is authenticated
   *  (disconnected or mid-handshake): not known either way. */
  peerBrowserFit: boolean | null;
  /** The current host applies a page's input in the order it arrives (`browserInputOrder`). Absent means an older host, which may
   *  swap two controls it holds at once: each then waits for the answer before it. */
  peerBrowserInputOrder: boolean;
  /** The current host serves the encrypted HTTP media lane (`mediaE2ee` in
   *  its challenge). Absent means an older host: media stays on RPC. */
  peerMediaE2ee: boolean;
  /** This connection's media session label (its handshake challenge) once the
   *  media key was handed to the service worker; null otherwise. */
  mediaSid: string | null;
  legacyVisibleSessionsQueue: Promise<unknown>;
  pendingReconnectNotification: boolean;
  viewResumeToken: string | null;
  carriedResumeToken: string | null;
  deltaEpoch: number;
  approvalVerificationInFlight: boolean;
  relayBinaryFrames: boolean;
  // Unsolicited resync requests (relay drop hint, foreground wake) share one
  // short debounce: a tab that flips visibility repeatedly must not pull a
  // full transcript per flip, while a real gap still recovers immediately.
  lastResyncAt: number;
  trailingResyncTimer: number | null;
  // NAT/carrier middleboxes silently drop idle WebSockets and the browser cannot send protocol pings: an app-level ping/pong detects it.
  heartbeatSentAt: number;
  awaitingPong: boolean;
  wakePongTimer: number | null;
  // Any inbound frame already proves this leg is alive. The keepalive lane
  // therefore exists ONLY for a silent socket: a busy session never spends a
  // probe, and never risks the recycle that a lost pong triggers.
  lastTrafficAt: number;
  // The open leg the page went into the background with (or a wake probed),
  // until a wake probe proves it again. Its death is the background's cost,
  // so its redial runs silently instead of raising the disconnect surface.
  unprovenSocket: WebSocket | null;
  // The resync a wake asked for, sent once that wake's probe is answered.
  resyncAfterWakeProbe: boolean;
  backgroundSuspended: boolean;
  resyncOnWake: boolean;
  reconnectTimer: number | null;
  backgroundGraceTimer: number | null;
}

/** The long-lived collaborators every module reads. */
export interface RemoteShimCollaborators {
  pending: Map<number, PendingCall>;
  limits: ReturnType<typeof createRelayPayloadLimits>;
  stateListeners: Set<(snapshot: SessionSnapshot) => void>;
  sessionsCatalog: ReturnType<typeof createRemoteCatalog<DesktopSessionSummary>>;
  agentsCatalog: ReturnType<typeof createRemoteCatalog<DesktopAgentPoolRow>>;
  sessionInbox: ReturnType<typeof createRemoteSessionInbox>;
  /** Told each time a `setVisibleSessions` of the page has settled (the view followed what the panes name and let go of the rest). */
  viewSettledListeners: Set<() => void>;
  /** Told the id of each session the core deleted: announced (`thread/deleted`), or answered not to exist (`sessionGone`). */
  sessionDeletedListeners: Set<(sessionId: string) => void>;
  /** The core answered that it does not have this session: told as its announced deletion is. */
  sessionGone(sessionId: string): void;
  /** Told by `sessionGone` before the app listened: the first listener's. */
  untoldDeletions: Set<string>;
  termListeners: Set<(event: { id: string; data: string; reset?: true }) => void>;
  termSizeOwnerListeners: Set<(event: TerminalSizeOwnerEvent) => void>;
  termActivityListeners: Set<(event: TerminalActivityEvent) => void>;
  folderChangeListeners: Set<(dir: string) => void>;
  activityRailPinsListeners: Set<(state: ActivityRailPinsState) => void>;
  providerModelsListeners: Set<(change: ProviderModelsChange) => void>;
  desktopNoticeListeners: Set<(notice: DesktopNotice) => void>;
  settingsChangedListeners: Set<(change: SettingsChange) => void>;
  setupOpenListeners: Set<(request: SetupOpenRequest) => void>;
  turnReviewChangedListeners: Set<() => void>;
  orchestrationModeListeners: Set<(change: OrchestrationModeChange) => void>;
  updaterListeners: Set<(state: DesktopUpdaterState) => void>;
  remoteBrowserFrameListeners: Set<(frame: DesktopRemoteBrowserStreamFrame) => void>;
  remoteBrowserWebrtcListeners: Set<(signal: RemoteWebrtcDesktopSignal) => void>;
  browserOpenListeners: Set<(request: DesktopBrowserOpenRequest) => void>;
  terminalRunListeners: Set<(request: DesktopTerminalRunRequest) => void>;
  remoteBrowserTabListeners: Set<(tabs: DesktopRemoteBrowserTab[]) => void>;
  browserPageIdentityListeners: Set<(origin: string) => void>;
  browserImportProgressListeners: Set<(progress: DesktopBrowserImportProgress) => void>;
  lspDiagnosticsListeners: Set<(event: DesktopLspDiagnosticEvent) => void>;
  lspStatusListeners: Set<(event: DesktopLspStatusEvent) => void>;
  visualizeListeners: Set<(event: DesktopVisualizeEvent) => void>;
  browserApprovalListeners: Set<(prompt: DesktopBrowserApprovalEvent) => void>;
  /** Currently open Browser Use approval prompts offered by the core, keyed by request id. */
  browserApprovals: Map<string, PendingRemoteBrowserApproval>;
  browserApprovalSessionListeners: Set<(sessionIds: string[]) => void>;
  /** The last browser-approval session list the PC sent (each handshake sends one). */
  browserApprovalSessionIds: string[];
  activeLanes: Set<string>;
  viewBaselines: ReturnType<typeof createRemoteViewBaselineCache>;
  sessionsDecoder: ReturnType<typeof createKeyedListDeltaDecoder<DesktopSessionSummary>>;
  agentPoolDecoder: ReturnType<typeof createKeyedListDeltaDecoder<DesktopAgentPoolRow>>;
  rosterCache: ReturnType<typeof createRemoteRosterCache<DesktopSessionSummary>>;
  /** Visualize pages built over this pairing (memory-only). */
  visualizePages: RemotePageCache;
  stateDecoder: ReturnType<typeof createSnapshotDeltaDecoder>;
  sessionStateDecoders: Map<string, ReturnType<typeof createSnapshotDeltaDecoder>>;
  compactFrames: ReturnType<typeof createCompactTranscriptExpander>;
  // Recycling a silent socket is invisible maintenance: nothing is waiting on
  // an answer, so the redial that follows must not raise the disconnect
  // surface. A close with calls in flight keeps the normal, visible path.
  quietRecycledSockets: WeakSet<WebSocket>;
}

/** What the phone's pieces publish for one another: pairing (remote-shim-pairing.ts) and the protocol link
 *  (remote-shim-phone.ts). */
export interface RemoteShimServices {
  // remote-shim-pairing.ts
  currentToken: () => string;
  waitForCredential: () => Promise<void>;
  wsUrl: () => string;
  ensureClientRegistration: () => Promise<void>;
  /** The phone app's PC list, on a page the app opened by itself with other PCs saved. */
  pcList?: { open: () => void; keepAcrossReload: () => void };
  // Spelled out, not taken from remote-pairing-screen.ts: its surface probes import React, which the phone's own check never installs.
  showPairingScreen: (message: string, autoAsk?: boolean, title?: string, recovery?: 'reload' | ReleaseOffer) => void;
  adoptApproval: (credential: string, material: RelayE2EEPairingMaterial) => Promise<boolean>;
  /** Fill a credential missing from localStorage from its durable copy. */
  restoreDurablePairing: () => Promise<void>;
  verifyApprovedConnection: () => Promise<void>;
  resetApprovalAndAsk: (message: string) => void;
  /** This pairing's device key from its durable record, made there first; null when the record cannot hold one. */
  deviceKey: () => Promise<RelayE2EEDeviceKey | null>;
  /** Whether this pairing's PC has offered device keys, from its durable record; rejects when the record cannot be read. */
  deviceKeysOffered: () => Promise<boolean>;
  /** What this phone stores of its last view (remote-stored-view.ts). */
  storedView?: RemoteStoredView;
  // remote-shim-phone.ts
  /** The phone's connection (apps/mobile/src/phone-boot.ts). */
  phone: PhoneLink;
  fanOut: <T>(listeners: Set<(value: T) => void>, value: T) => void;
  dispatchState: (snapshot: SessionSnapshot) => void;
  /** Tell the page its lanes may have a gap (it re-reads what it shows). */
  requestResync: () => void;
  resetDeltaState: () => void;
  publishLanes: () => void;
  laneSubscription: <T>(lane: string, listeners: Set<T>, listener: T) => () => void;
  /** Resolves once the client is up. */
  connect: () => Promise<unknown>;
  invoke: <T = unknown>(method: string, params?: unknown[]) => Promise<T>;
  /** `attempt`: the call is one attempt of a send (remote-shim-protocol.ts `call`). */
  call: <T = unknown>(method: string, params?: unknown[], attempt?: SendAttempt, signal?: AbortSignal) => Promise<T>;
  readCatalog: <T>(
    catalog: ReturnType<typeof createRemoteCatalog<T>>,
    method: 'listSessions' | 'listAgentPool'
  ) => Promise<T[]>;
  fire: (method: string, params: unknown[]) => void;
}

/** The part of the phone's connection the DesktopApi table uses. */
export interface PhoneLink {
  start(): Promise<unknown>;
  synced(): Promise<void>;
  setVisibleSessions(threadIds: readonly string[]): Promise<boolean>;
  /** The connection that is up already folds this thread. */
  follows(threadId: string): boolean;
  refreshScreen(): void;
  recycle(): void;
  /** Starts the app's mount-time reads beside the first view sync (Node's prefetchBootReads). */
  prefetchBootReads(reads: ReadonlyArray<readonly [string, unknown[]]>): void;
  /** What a send made now waits for its answer over (phone-boot.ts `sendLink`). */
  sendLink?(): SendLink;
}
export type RemoteShimContext = RemoteShimState & RemoteShimCollaborators & RemoteShimServices;

const restoreVisibleSessionIds = (): string[] => {
  let restored: unknown = [];
  try {
    restored = JSON.parse(localStorage.getItem(VISIBLE_SESSIONS_STORAGE_KEY) || '[]');
  } catch {
    /* fall through to the established last-session key */
  }
  if (Array.isArray(restored)) {
    const sessionIds = restored
      .filter((value): value is string => typeof value === 'string' && value.length > 0)
      .slice(0, MAX_RESTORED_VISIBLE_SESSIONS);
    if (sessionIds.length > 0) return sessionIds;
  }
  // First launch after this optimization has no dedicated visible-session
  // record yet. The older startup key still names the focused conversation,
  // so that launch receives the same head start instead of waiting one visit.
  try {
    const lastSessionId = localStorage.getItem(LAST_SESSION_STORAGE_KEY) || '';
    return /^[A-Za-z0-9_-]+$/u.test(lastSessionId) ? [lastSessionId] : [];
  } catch {
    return [];
  }
};

/** Read the persisted identity and pairing, then build the context. The
 *  services are absent until the install* functions run. */
export const createRemoteShimContext = (): RemoteShimContext => {
  // The relay serves this container under /d/<deviceId>/; the cookie covers a navigation outside the route.
  let serverBase = '';
  let deviceId = '';
  let keys = remotePairingKeys(location.origin, '');
  try {
    // Before the device label is overwritten by this route: credentials from
    // before namespacing belong to the device that label names.
    migrateLegacyRemotePairing(localStorage, location.origin);
    clearForgottenPcs();
    deviceId = readRemoteDeviceId(location.pathname, document.cookie) || localStorage.getItem(DEVICE_STORAGE_KEY) || '';
    keys = remotePairingKeys(location.origin, deviceId);
    const storedServer = localStorage.getItem(keys.server) || '';
    serverBase = normalizeRemoteRelayOrigin(storedServer) || location.origin;
    if (storedServer && !normalizeRemoteRelayOrigin(storedServer)) {
      clearStoredRemotePairing(localStorage, keys);
    }
    if (deviceId) localStorage.setItem(DEVICE_STORAGE_KEY, deviceId);
  } catch {
    /* entry screen */
  }

  // Credentials only ever come from an approval on the desktop, so this
  // container either already holds its own or has to ask for one. Nothing is
  // read out of the URL: the entry link carries a route, never a secret.
  let token = '';
  let e2eePublicKey = '';
  let e2eeSecret = '';
  try {
    token = localStorage.getItem(keys.token) || '';
    e2eePublicKey = localStorage.getItem(keys.e2eePublicKey) || '';
    e2eeSecret = localStorage.getItem(keys.e2eeSecret) || '';
  } catch {
    /* token stays empty; the entry screen asks for approval */
  }
  const e2eePairing: RelayE2EEPairingMaterial | null =
    e2eePublicKey && e2eeSecret ? { version: 1, serverPublicKey: e2eePublicKey, pairingSecret: e2eeSecret } : null;
  let browserId = '';
  let browserIdStored = false;
  try {
    const storedBrowserId = localStorage.getItem(keys.browserId) || '';
    browserIdStored = Boolean(storedBrowserId);
    // An id kept without its credential (dropped, or evicted from storage) stays paired on the relay, which pairs an id once: it is
    // replaced. A pending claim's id is the one its approval is minted for. A durable copy restores its own id with its credential.
    const orphaned = !token && !localStorage.getItem(keys.claim);
    browserId = (!orphaned && storedBrowserId) || newBrowserId();
    localStorage.setItem(keys.browserId, browserId);
  } catch {
    browserId = newBrowserId();
  }
  let everPaired = false;
  try {
    everPaired = localStorage.getItem(keys.paired) === '1';
  } catch {
    /* no storage */
  }
  const lastVisibleSessionIds = restoreVisibleSessionIds();
  const hidden = document.visibilityState === 'hidden';

  const ctx = {} as RemoteShimContext;
  const pending = new Map<number, PendingCall>();
  const sessionsDecoder = createKeyedListDeltaDecoder<DesktopSessionSummary>();
  const state: RemoteShimState = {
    serverBase,
    deviceId,
    pairingKeys: keys,
    token,
    e2eePairing,
    browserId,
    deviceKeys: RELAY_DEVICE_KEYS,
    clientRegistered: canReuseStoredRemoteClientRegistration({
      everPaired,
      token,
      hasE2eePairing: Boolean(e2eePairing),
    }),
    registrationInFlight: null,
    socket: null,
    openPromise: null,
    openingSocket: null,
    openingStartedAt: 0,
    retireConnection: null,
    lastVisibleSessionIds,
    restoredVisibleSessionIds: [...lastVisibleSessionIds],
    lastScreenSessionIds: [],
    visualizePanelIds: [],
    requestedViewSyncKey: null,
    everConnected: false,
    everPaired,
    browserIdStored,
    retryMs: 0,
    nextId: 1,
    secureChannel: null,
    transport: null,
    transportMedia: null,
    createTransportMedia: createRemoteTransportMediaClient,
    connectionReady: false,
    peerViewSync: false,
    peerRemoteParity: false,
    peerNativePush: false,
    peerBrowserParity: false,
    peerBrowserDrive: false,
    peerBrowserSessionTabs: false,
    peerTermSizeOwner: false,
    peerHostDirectories: false,
    peerUsageRequests: false,
    peerProjectRecovery: false,
    peerRouteAutoEffort: false,
    peerRouteEffortAuto: false,
    peerVisualize: false,
    peerFileDownloads: false,
    peerSecretInput: false,
    peerBrowserWebrtc: 0,
    peerBrowserFit: null,
    peerBrowserInputOrder: false,
    peerMediaE2ee: false,
    mediaSid: null,
    legacyVisibleSessionsQueue: Promise.resolve(),
    pendingReconnectNotification: false,
    viewResumeToken: null,
    carriedResumeToken: null,
    deltaEpoch: 0,
    approvalVerificationInFlight: false,
    relayBinaryFrames: false,
    lastResyncAt: 0,
    trailingResyncTimer: null,
    heartbeatSentAt: 0,
    awaitingPong: false,
    wakePongTimer: null,
    lastTrafficAt: 0,
    unprovenSocket: null,
    resyncAfterWakeProbe: false,
    backgroundSuspended: hidden,
    resyncOnWake: hidden,
    reconnectTimer: null,
    backgroundGraceTimer: null,
  };
  // The authenticated pairing (server, device, keys) per-connection caches
  // are keyed to; none without one.
  const pairingScope = (): string | null =>
    ctx.e2eePairing
      ? [ctx.serverBase, ctx.deviceId, ctx.e2eePairing.serverPublicKey, ctx.e2eePairing.pairingSecret].join('\n')
      : null;
  const collaborators: RemoteShimCollaborators = {
    pending,
    limits: createRelayPayloadLimits({ pending, showToast: showRemoteToast }),
    stateListeners: new Set(),
    sessionsCatalog: createRemoteCatalog<DesktopSessionSummary>(),
    agentsCatalog: createRemoteCatalog<DesktopAgentPoolRow>(),
    sessionInbox: createRemoteSessionInbox({
      onGap: () => ctx.requestResync(),
      onPublish: (update) => ctx.storedView?.heard(update),
    }),
    viewSettledListeners: new Set(),
    sessionDeletedListeners: new Set(),
    sessionGone(sessionId) {
      ctx.storedView?.deleted(sessionId);
      if (!ctx.sessionDeletedListeners.size) ctx.untoldDeletions.add(sessionId);
      for (const listener of [...ctx.sessionDeletedListeners]) listener(sessionId);
    },
    untoldDeletions: new Set(),
    termListeners: new Set(),
    termSizeOwnerListeners: new Set(),
    termActivityListeners: new Set(),
    folderChangeListeners: new Set(),
    activityRailPinsListeners: new Set(),
    providerModelsListeners: new Set(),
    desktopNoticeListeners: new Set(),
    settingsChangedListeners: new Set(),
    setupOpenListeners: new Set(),
    turnReviewChangedListeners: new Set(),
    orchestrationModeListeners: new Set(),
    updaterListeners: new Set(),
    remoteBrowserFrameListeners: new Set(),
    remoteBrowserWebrtcListeners: new Set(),
    browserOpenListeners: new Set(),
    terminalRunListeners: new Set(),
    remoteBrowserTabListeners: new Set(),
    browserPageIdentityListeners: new Set(),
    browserImportProgressListeners: new Set(),
    lspDiagnosticsListeners: new Set(),
    lspStatusListeners: new Set(),
    visualizeListeners: new Set(),
    browserApprovalListeners: new Set(),
    browserApprovals: new Map(),
    browserApprovalSessionListeners: new Set(),
    browserApprovalSessionIds: [],
    activeLanes: new Set(),
    viewBaselines: createRemoteViewBaselineCache(),
    sessionsDecoder,
    agentPoolDecoder: createKeyedListDeltaDecoder<DesktopAgentPoolRow>(),
    // Keyed to this pairing: another desktop or a re-pair never reads it.
    // Memory-only: the rows carry conversation titles, which the phone/browser
    // keeps on the device only encrypted (remote-conversation-privacy.ts).
    rosterCache: createRemoteRosterCache<DesktopSessionSummary>({
      storage: null,
      scope: pairingScope,
      decoder: sessionsDecoder,
      onMismatch: () => {
        reportRemoteConnectionIssue('sessions-gap');
        ctx.requestResync();
      },
    }),
    // Another pairing (re-pair, another desktop, signed out) reads none of it.
    visualizePages: createRemotePageCache(pairingScope),
    stateDecoder: createSnapshotDeltaDecoder(),
    sessionStateDecoders: new Map(),
    compactFrames: createCompactTranscriptExpander(),
    quietRecycledSockets: new WeakSet(),
  };
  return Object.assign(ctx, state, collaborators);
};
