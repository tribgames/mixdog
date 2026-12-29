import { join } from 'node:path';
import { app, BrowserWindow, webContents, type WebContents } from 'electron';

import type {
  DesktopBrowserImportProgress,
  DesktopCookieAutoImportRequest,
  DesktopCookieAutoImportStatus,
  DesktopRemoteBrowserTab,
  DesktopBrowserViewportConfig,
  DesktopBrowserPageFrame,
  DesktopBrowserPageIdentity,
  DesktopBrowserPageResample,
  DesktopBrowserPageControl,
  DesktopBrowserTabControlResult,
  DesktopRemoteBrowserControl,
  DesktopRemoteBrowserStreamFrame,
  DesktopRemoteBrowserStreamOptions,
} from '../../shared/contract';
import type { DesktopBrowserTakeoverOpenResult, DesktopLoginTakeover } from '../../shared/contract-browser';
import {
  isRemoteWebrtcPageInput,
  remoteWebrtcSourceKey,
  type RemoteScreenDisplaySummary,
  type RemoteWebrtcDesktopSignal,
} from '../../shared/remote-webrtc';
import {
  createRemoteScreenSources,
  parseRemoteScreenAccess,
  type RemoteScreenSources,
  type RemoteScreenSourcesDeps,
} from '../remote-screen/screen-webrtc-sources';
import { type BrowserRemoteMethod, runBrowserRemoteRequest } from '../remote-browser-methods';
import { createRemoteWebrtcHost, type RemoteWebrtcHost } from '../remote-webrtc/host';
import { createRemoteWebrtcSenderWindow, type RemoteWebrtcSenderPage } from '../remote-webrtc/sender-window';
import type { BrowserEnginePorts } from '../host/browser-engine';
import type { BrowserLiveControl } from '../host/browser-live-control';
import type { StreamedPage } from '../host/browser-page-report';
import type { BrowserSurfaceSource } from '../host/browser-surface-report';
import type { BrowserApprovalRequest } from './action-approval';
import type { createBrowserCommandRunner } from './agent-bridge';
import { BACKGROUND_RECLAIM_INTERVAL_MS } from './command';
import { createBrowserCommandToolkit, guestProcessMemoryMb } from './command-toolkit';
import type { BrowserCredentialFillResult } from './credential-autofill';
import { cardHoldsPage, createBrowserHostAgent } from './host-agent';
import { browserLoadId } from './host-state';
import type { SavedLoginWorkerPort } from './saved-login-host';
import { createBrowserHostFoundation } from './host-foundation';
import { secretInputs } from '../secret-input';
import type { CoreRequest } from './bridge-forward';
import { createBrowserEmulationOwner } from './host-policy';
import type { BrowserPermissionPolicyStore } from './permissions';
import {
  createBrowserHostDisplayMethods,
  createBrowserHostLifecycleMethods,
  createBrowserRemoteHostMethods,
  createBrowserSessionRelease,
} from './host-methods';
import { createBrowserHostPages } from './host-pages';
import { createBrowserHostPresentation } from './host-presentation';
import { createBrowserLocalPageControl } from './local-page-control';
import { closePage } from './leave-confirmation';
import { readSignInPage, signInStarts } from './imported-sign-in';
import { loginNavigationUrl, reloadPageAfterSignIn } from './login-takeover';
import { createNativeFallback } from './native-fallback';
import type { BrowserNativePlacement, BrowserNativeRect } from './native-view';
import { createNewTabWaiters, type NewTabWatch } from './new-tab-waiters';
import { type BrowserPartWindows, followBrowserParts } from './part-views';
import { createHandedOverPage, type TakeoverPage } from './user-takes-page';
import { normalizePageUrl } from './url-policy';
import { takeoverRevealDetail } from './page-reveal';
import { reclaimIdleUserSessions } from './page-power';
import { createBrowserProfileHostMethods, createCookieAutoImporter } from './profile-host-methods';
import type { CookieAutoImporterDeps } from './profile-import-auto';
import { browserSessionId } from './session-registry';
import type { BrowserSignedInSite } from './signed-in-sites';
import type { VaultLoginSummary } from './credential-vault';
import type { LinkedSignIn } from './linked-sign-in';
import type {
  BrowserCredentialSuggestion,
  BrowserHistoryEntry,
  BrowserImportRequest,
  BrowserImportResult,
  BrowserImportSource,
} from './profile-import';

export type {
  BrowserCommand,
  BrowserCommandResult,
  BrowserSnapshotResultOptions,
} from './command';

/** One live page and the facts the reclaim rules read about it. */
export interface BrowserPageRetention {
  /** The owning session's id tail: enough to tell sessions apart in a log. */
  session: string;
  webContentsId: number;
  kind: 'primary' | 'agent' | 'popup' | 'user';
  shownBy: 'panel' | 'native' | 'remote' | null;
  /** An agent command is driving it, whether or not something also displays it. */
  driven: boolean;
  keepAlive: boolean;
  /** The current document holds a person's edits (typed text, attached files). */
  edited: boolean;
  /** The current document holds the agent's own edits. */
  agentEdited: boolean;
  secret: boolean;
  dialog: boolean;
  busy: boolean;
  idleMs: number;
  /** Since the session's latest turn finished; null while one is live or none is known. */
  turnFinishedMs: number | null;
}

export interface BrowserHost {
  browserPageFrame(
    sessionId: string,
    previousFrameId?: string,
    texture?: boolean
  ): Promise<DesktopBrowserPageFrame | DesktopBrowserPageResample>;
  browserPageControl(
    sessionId: string,
    input: DesktopBrowserPageControl
  ): Promise<DesktopBrowserTabControlResult | void>;
  /** Page facts without pixels, for a pane whose page is natively presented. */
  browserPageMetadata(sessionId: string): Promise<DesktopBrowserPageFrame>;
  /** Show the session's current page natively at `rect` (shell CSS pixels), or
   *  park it. `enabled` is false when native presentation is not turned on. */
  browserPresentNative(
    sessionId: string,
    rect: BrowserNativeRect | null,
    placement?: BrowserNativePlacement
  ): { enabled: boolean; shown: boolean; focused?: boolean };
  /** The session's page in element fullscreen, if any, gives the window back. */
  browserLeaveFullscreen(sessionId: string): void;
  /** Opt-in agent bridge: on serves the runtime's `browser` tool, off tears
   *  it down (server, discovery file, agent offscreen pages). The browser
   *  pane infrastructure stays live either way. */
  setBridgeEnabled(enabled: boolean): void;
  /** What serves a browser command (bridge or `host/browser/command` alike). */
  commandRunner: ReturnType<typeof createBrowserCommandRunner>;
  /** What the protocol host role (`host/*`, main/host/index.ts) drives: commands, live view and input, tab facts. */
  hostRole(): {
    runner: ReturnType<typeof createBrowserCommandRunner>;
    view: {
      remoteBrowserStream(sessionId: string, options: DesktopRemoteBrowserStreamOptions | null): Promise<void>;
      remoteBrowserControl(sessionId: string, control: DesktopRemoteBrowserControl): Promise<unknown>;
      /** The streamed page's document and locked geometry (`host/browser/page`); null when not streamed. */
      streamedPage(sessionId: string): StreamedPage | null;
    };
    tabs: { remoteTabsWatch(on: boolean): DesktopRemoteBrowserTab[] };
    /** The window-process end of a paired client's non-tool browser request (history, tabs, credentials, import). */
    remote(method: BrowserRemoteMethod, args: unknown[]): Promise<unknown>;
    /** The streamed page's resize and video limit (a phone's resize-request and ready.videoLimit). */
    liveControl: BrowserLiveControl;
    /** A session's surface revealed or hidden (`host/browser/surface`). */
    surfaces: BrowserSurfaceSource;
    /** What the engine lane (`host/browser/*` engine methods, host/browser-engine/index.ts) is built from. */
    engine: BrowserEnginePorts;
  };
  releaseSession(sessionId: string, options?: { restore?: boolean }): void;
  /** Drops any suspended restore descriptors for an ended session. */
  forgetSuspendedSession(sessionId: string): void;
  /** Ensures the browser partition is initialized and returns its session. */
  ensurePartitionSession(): Electron.Session;
  /** Settles once the partition's saved cookies are restored (initializing it first). */
  partitionReady(): Promise<void>;
  /** Every live page with what keeps it loaded, for the memory diagnostics: no URL or title. */
  pageRetention(now?: number): BrowserPageRetention[];
  /** A browser takeover starts: the page it hands over (its `tab`, else the
   *  agent's page) is fixed now, whatever tabs move later. */
  captureTakeoverPage(sessionId: string, takeover: TakeoverPage): void;
  /** Shows that page in the conversation's browser panel, opened again when its
   *  tab went away; never rejects. */
  openTakeoverPage(sessionId: string, takeover: TakeoverPage): Promise<DesktopBrowserTakeoverOpenResult>;
  /** Takeover `id` ended; `done`: the user finished it, so the agent's page
   *  reloads when it may not show the sign-in yet. */
  endTakeoverPage(sessionId: string, id: string, done: boolean): void;
  setGuestActive(sessionId: string, webContentsId: number, active: boolean, pixels?: boolean): void;
  /** Pane `pane` of shell `sender` started (`true`) or stopped reading the
   *  session's pages: opening asks for its page (the blank start page if it
   *  has none), and the last one closing confirms a fold (panel-fold). */
  browserPanelShown(sessionId: string, shown: boolean, sender: Pick<WebContents, 'id' | 'on'>, pane: string): void;
  configureGuestViewport(sessionId: string, webContentsId: number, config: DesktopBrowserViewportConfig): Promise<void>;
  browserImportSources(): Promise<BrowserImportSource[]>;
  browserImport(request: BrowserImportRequest): Promise<BrowserImportResult>;
  /** 설정 › 인증 관리: the setting, saved-key state and last run of the automatic cookie import. */
  browserCookieAutoImportStatus(): Promise<DesktopCookieAutoImportStatus>;
  browserCookieAutoImportConfigure(request: DesktopCookieAutoImportRequest): Promise<DesktopCookieAutoImportStatus>;
  /** Drop the saved Chrome key; the next import prompts once and saves it again. */
  browserCookieAutoImportForgetKey(): Promise<DesktopCookieAutoImportStatus>;
  browserHistorySearch(query: string): Promise<BrowserHistoryEntry[]>;
  browserCredentialSuggestions(sessionId: string): Promise<BrowserCredentialSuggestion[]>;
  /** With `fillId`: a login takeover's card, into the page it was bound to. */
  browserCredentialFill(sessionId: string, credentialId: string, fillId?: string): Promise<BrowserCredentialFillResult>;
  /** Sites the managed profile stays signed in to (names and counts only). */
  browserSignedInSites(): Promise<BrowserSignedInSite[]>;
  /** Sign out of one site: its cookies and its pages' storage. */
  browserSignOutSite(site: string): Promise<number>;
  /** Every sign-in, all site storage, and the data imported from Chrome. */
  browserClearSignIns(): Promise<void>;
  /** 설정 › 인증 관리: the saved logins, with no passwords or authenticator keys. */
  browserVaultLogins(): Promise<VaultLoginSummary[]>;
  /** Add (no id) or edit (id) a saved login; secrets flow in only. */
  browserVaultSave(input: {
    id?: string;
    origin: string;
    username: string;
    password?: string;
    totpSecret?: string;
    note?: string;
  }): Promise<void>;
  /** Delete a saved login by id. */
  browserVaultDelete(id: string): Promise<boolean>;
  /** 설정 › 인증 관리: which identity provider (and account, when known) each
   *  site was last signed in with through Browser Use (no token, ever). */
  browserLinkedSignIns(): Promise<LinkedSignIn[]>;
  /** Forget one linked sign-in by id. */
  browserLinkedSignInDelete(id: string): Promise<boolean>;
  /** Title, site icon and thumbnail this browser recorded for `url`, or null.
   *  `preview`: a page card asks; without a thumbnail, the page's own preview
   *  is read in the background and announced as a change. */
  browserPageIdentity(url: string, preview?: boolean): DesktopBrowserPageIdentity | null;
  /** Wait for the pane to create the tab that request `requestId` asked for
   *  (resolves with its agent-facing page id, `p…`). Call before asking the
   *  pane, and send the same id with the request. */
  watchNewTab(sessionId: string, requestId: string): NewTabWatch;
  /** Start/renew (options) or stop (null) streaming a session's live frames. */
  remoteBrowserStream(sessionId: string, options: DesktopRemoteBrowserStreamOptions | null): Promise<void>;
  remoteBrowserControl(
    sessionId: string,
    input: DesktopRemoteBrowserControl
  ): Promise<DesktopBrowserTabControlResult | void>;
  /** The main-workspace browser tabs a paired client may switch between. */
  remoteTabs(): DesktopRemoteBrowserTab[];
  /** Start/stop publishing tab changes; returns the current list. */
  remoteTabsWatch(on: boolean): DesktopRemoteBrowserTab[];
  /** Open a new main-workspace tab on `url`. */
  remoteTabOpen(url: string): Promise<DesktopRemoteBrowserTab>;
  /** A paired client's WebRTC live-view signal (shared/remote-webrtc.ts), with
   *  the ICE servers the service resolved for a `ready`. */
  remoteWebrtcSignal(clientId: string, signal: unknown, iceServers: unknown): Promise<void>;
  /** That client stopped streaming the source. */
  remoteWebrtcViewerLeft(clientId: string, sourceKey: string): void;
  /** The displays a screen source may show; absent without screen sources. */
  remoteScreenDisplays?(): Promise<RemoteScreenDisplaySummary[]>;
  /** A paired client's whole-PC screen access, pushed by the service
   *  (remote-screen/screen-webrtc-sources.ts); absent without screen sources. */
  remoteScreenAccess?(clientId: string, access: unknown): Promise<void>;
  /** App quit: every screen session releases its input and stops within
   *  `SCREEN_QUIT_BUDGET_MS`. */
  stopRemoteScreens(): Promise<void>;
  dispose(): Promise<void>;
}

function collectPageRetention(
  base: Pick<ReturnType<typeof createBrowserHostFoundation>, 'sessions' | 'state' | 'display' | 'isBackgroundBusy'>,
  now: number
): BrowserPageRetention[] {
  const { sessions, state, display } = base;
  const rows: BrowserPageRetention[] = [];
  for (const sessionId of sessions.sessionIds()) {
    const finishedAt = sessions.turnFinishedAt(sessionId);
    const add = (guest: WebContents, kind: BrowserPageRetention['kind'], keepAlive: boolean, busy: boolean) => {
      if (guest.isDestroyed()) return;
      const record = state.peek(guest);
      rows.push({
        session: sessionId.slice(-8),
        webContentsId: guest.id,
        kind,
        shownBy: display.shownBy(guest),
        driven: display.power.isDriven(guest),
        keepAlive,
        edited: record?.userEdits === true,
        agentEdited: record?.agentEdits === true,
        secret: Boolean(record?.sensitiveValues?.size),
        dialog: Boolean(record?.pendingDialog || record?.pendingFileChooser),
        busy,
        idleMs: now - display.power.lastActiveAt(guest),
        turnFinishedMs: finishedAt === undefined ? null : now - finishedAt,
      });
    };
    for (const guest of sessions.visibleGuests(sessionId)) add(guest, 'primary', false, false);
    for (const [name, page] of sessions.backgroundPages(sessionId)) {
      add(page.guest, page.kind, page.keepAlive === true, base.isBackgroundBusy(sessionId, name));
    }
  }
  return rows;
}

function attachRemoteWebrtc(params: {
  remoteWebrtc: {
    sendSignal(clientId: string, signal: RemoteWebrtcDesktopSignal): Promise<unknown>;
    senderPage: RemoteWebrtcSenderPage;
    screens?: Omit<RemoteScreenSourcesDeps, 'sink' | 'log'>;
  };
  onDiagnostic?: (event: string, data: Record<string, unknown>) => void;
  remote: ReturnType<typeof createBrowserHostPresentation>['remote'];
  browserHost: BrowserHost;
}): {
  webrtc: RemoteWebrtcHost;
  screens: RemoteScreenSources | null;
  disposeSender: () => void;
} {
  const { remoteWebrtc, onDiagnostic, remote, browserHost } = params;
  let webrtc: RemoteWebrtcHost | null = null;
  let screens: RemoteScreenSources | null = null;
  const sender = createRemoteWebrtcSenderWindow(remoteWebrtc.senderPage);
  const report = (event: string, data: Record<string, unknown>): void => onDiagnostic?.(`remote-webrtc-${event}`, data);
  if (remoteWebrtc.screens) {
    const live = createRemoteScreenSources({
      ...remoteWebrtc.screens,
      // The WebRTC host exists by the time a session can start.
      sink: {
        geometryChanged: (sourceKey, geometry) => webrtc?.geometryChanged(sourceKey, geometry),
        frame: (sourceKey, picture) => webrtc?.frame(sourceKey, picture),
        captureChanged: (sourceKey) => webrtc?.captureChanged(sourceKey),
        drawnTrack: (sourceKey, drawn) => webrtc?.drawnTrack(sourceKey, drawn),
        channelPush: (sourceKey, message) => webrtc?.channelPush(sourceKey, message),
      },
      log: (event) => onDiagnostic?.(`remote-screen-${event.type}`, { ...event }),
    });
    screens = live;
    browserHost.remoteScreenDisplays = () => live.displays();
    browserHost.remoteScreenAccess = (clientId, access) => live.setAccess(clientId, parseRemoteScreenAccess(access));
  }
  webrtc = createRemoteWebrtcHost({
    sender,
    sendSignal: remoteWebrtc.sendSignal,
    // A browser source is a session a paired client streams now; its input
    // takes the relay's own page-input path (document guard, serialized).
    // A screen source is the paired client's own whole-PC session.
    sources: (source, viewer) => {
      if (source.kind === 'screen') return screens?.resolve(source, viewer) ?? null;
      if (source.kind !== 'browser') return null;
      const sessionId = source.sessionId;
      if (!remote.streamedPage(sessionId)) return null;
      return {
        source,
        start: () => undefined,
        stop: () => undefined,
        page: () => remote.streamedPage(sessionId) ?? { documentId: null, geometry: null },
        dispatch: async (control) => {
          if (!isRemoteWebrtcPageInput(control)) throw new TypeError('A browser source takes page input only.');
          await browserHost.remoteBrowserControl(sessionId, control);
        },
        resize: (request) => remote.resize(sessionId, request),
        videoLimit: (limit) => remote.widenVideo(sessionId, limit),
      };
    },
    report,
  });
  return { webrtc, screens, disposeSender: () => sender.dispose() };
}

/** How long the agent waits, after the user finished a sign-in, for its page to load again. */
const AFTER_SIGN_IN_LOAD_MS = 8_000;

/** The pages takeovers hand over, never merely the panel's selected tab, over
 *  this host's own pages, passkey fence and panel. */
export function createHostHandedOverPages(parts: {
  base: Pick<
    ReturnType<typeof createBrowserHostFoundation>,
    'state' | 'sessions' | 'cdp' | 'display' | 'documents' | 'settle' | 'urlPolicy'
  > & {
    pageIdentity: Pick<ReturnType<typeof createBrowserHostFoundation>['pageIdentity'], 'store' | 'watch' | 'handOver'>;
  };
  tabs: ReturnType<typeof createBrowserHostPresentation>['tabs'];
  lifecycle: ReturnType<typeof createBrowserHostPages>['lifecycle'];
  retainGuest: (guest: WebContents) => void;
  changed: (sessionId: string, takeover: DesktopLoginTakeover) => void;
}) {
  const { tabs, lifecycle } = parts;
  const { state, sessions, cdp, display, documents, settle, urlPolicy, pageIdentity } = parts.base;
  /** How often a person acted in each page. */
  const acts = new WeakMap<WebContents, number>();
  const handedOver = createHandedOverPage({
    // The lookup selects nothing; the resolver says what is wrong with a reference that names no page.
    resolveTab: (sessionId, tab) =>
      tabs.findTabGuest(sessionId, tab) ?? tabs.resolveTargetGuest(sessionId, false, tab)?.guest ?? null,
    agentPage: (sessionId) => sessions.agentPage(sessionId),
    liveGuest: (sessionId) => sessions.liveGuest(sessionId),
    sessionOf: (guest) => sessions.sessionIdForGuest(guest),
    selectGuest: (sessionId, guest) => sessions.selectGuest(sessionId, guest),
    setAgentPage: (sessionId, guest, turn) => sessions.setAgentPage(sessionId, guest, turn),
    resumeAgentFollow: (sessionId) => sessions.resumeAgentFollow(sessionId),
    pageId: (guest) => state.pageId(guest),
    popupsOf: (sessionId, guest) =>
      [...sessions.backgroundPages(sessionId).values()]
        .filter((page) => page.opener === guest && !page.guest.isDestroyed())
        .map((page) => page.guest),
    commits: (guest) => state.peek(guest)?.documentCommits ?? 0,
    crashed: (guest) => state.peek(guest)?.crashed === true,
    hold: (guest) => {
      const release = display.power.hold(guest);
      const picturesAgain = pageIdentity.handOver(guest);
      state.for(guest).handedOver = true;
      return () => {
        state.for(guest).handedOver = false;
        const owner = sessions.sessionIdForGuest(guest);
        const page = owner ? sessions.backgroundPageForGuest(owner, guest) : undefined;
        // Counted as idle from now, not from before the user had it.
        if (page) page.lastUsedAt = Date.now();
        picturesAgain();
        release();
      };
    },
    onScreen: (guest) => display.isOnScreen(guest),
    fence: {
      up: (guest) => cdp.isWebAuthnSuppressed(guest),
      lift: (guest) => cdp.stopDriving(guest),
      raise: (guest) => cdp.suppressWebAuthn(guest),
    },
    retain: parts.retainGuest,
    favicon: (url) => pageIdentity.store.lookup(url)?.favicon,
    address: (url, login) => (login ? loginNavigationUrl(url, urlPolicy) : normalizePageUrl(url, urlPolicy)),
    reopen: (sessionId, pageId) => lifecycle.reopenPage(sessionId, pageId),
    load: (guest, url) => {
      if (state.takeCrashed(guest)) state.invalidateInteraction(guest);
      if (url) void guest.loadURL(url).catch(() => undefined);
      else guest.reload();
    },
    offersFollow: (pageIds, guest) => secretInputs.reopenOffers(pageIds, state.pageId(guest)),
    close: (guest) => void closePage(guest),
    // The request names the handed-over page (never a guessed tab), so a child
    // session's takeover opens it in the delegating conversation.
    reveal: (sessionId, guest) =>
      lifecycle.requestBrowserSurface(
        sessionId,
        'handoff',
        takeoverRevealDetail(guest, (page) => state.pageId(page))
      ),
    reload: async (guest) => {
      const release = display.power.hold(guest);
      try {
        if (await reloadPageAfterSignIn(guest, state.peek(guest))) {
          await settle.waitForLoadSettle(guest, AFTER_SIGN_IN_LOAD_MS);
        }
      } finally {
        release();
      }
    },
    pages: () =>
      sessions
        .sessionIds()
        .flatMap((sessionId) => [
          ...sessions.visibleGuests(sessionId),
          ...[...sessions.backgroundPages(sessionId).values()].map((page) => page.guest),
        ])
        .filter((guest) => !guest.isDestroyed()),
    signInPage: (guest, signal) =>
      readSignInPage(guest, state.for(guest), {
        collect: (target, expression) => documents.collect(target, expression, signal),
        occupied: (target) =>
          display.power.isDriven(target) ||
          cardHoldsPage({ pageId: state.pageId(target), loadId: browserLoadId(state, target) }),
        uses: (target) =>
          (acts.get(target) ?? 0) + display.power.drives(target) + secretInputs.fillsBegun(state.pageId(target)),
      }),
    signInStarts: (guest) => signInStarts(state.peek(guest), guest.getURL()),
    agentWaits: (sessionId, guest) => sessions.turnLive(sessionId) && sessions.agentPage(sessionId)?.guest === guest,
    changed: parts.changed,
  });
  state.onChange((guest, event) => {
    if (event.kind === 'changed') handedOver.pageChanged(guest, event.reason);
    else if (event.kind === 'personActed') {
      acts.set(guest, (acts.get(guest) ?? 0) + 1);
      handedOver.personActed(guest);
    }
  });
  display.onShownChanged(handedOver.screenChanged);
  pageIdentity.watch((origin) => handedOver.siteChanged(origin));
  return handedOver;
}

export function createBrowserHost(
  window: BrowserWindow,
  options: {
    /** The session's work runs on a remote server (ssh window), not this PC;
     *  private-network navigation stays blocked for it. */
    remoteSession: boolean;
    /** This desktop's host id (host/claim): the core's secret fill is answered with it. */
    hostId: string;
    onDiagnostic?: (event: string, data: Record<string, unknown>) => void;
    requestApproval?: (request: BrowserApprovalRequest, signal?: AbortSignal) => Promise<boolean>;
    /** When given, the loopback bridge forwards commands to the core (`browser/bridge/run`, `turn`, `abort`). */
    forwardBridgeCommand?: CoreRequest;
    chooseBrowserFiles?: (multiple: boolean) => Promise<{ canceled: boolean; filePaths: string[] }>;
    /** Every page (guest) the host creates, as it appears. */
    onGuest?: (guest: WebContents) => void;
    /** One live frame of a remotely streamed session, handed to the service. */
    publishRemoteFrame?: (frame: DesktopRemoteBrowserStreamFrame) => Promise<void>;
    /** A streamed page's document or locked geometry changed, or its stream ended (read with hostRole().view.streamedPage). */
    onStreamedPageChanged?: (sessionId: string) => void;
    /** The main-workspace tab list changed, for watching paired clients. */
    publishRemoteTabs?: (tabs: DesktopRemoteBrowserTab[]) => Promise<void>;
    /** Profile-import progress, for the paired client that may have started it. */
    publishRemoteImportProgress?: (progress: DesktopBrowserImportProgress) => Promise<void>;
    /** What the sign-in card shows of a session's open takeover changed. */
    onTakeoverChanged?: (sessionId: string, takeover: DesktopLoginTakeover) => void;
    /** The parts of the app in windows of their own: the browser ones show their pages here (part-views). */
    separateWindows?: BrowserPartWindows;
    /** Every event the window's page is sent, for the pages of its separate windows. */
    onRendererEvent?: (channel: string, ...args: unknown[]) => void;
    /** Sign in with a saved login by itself (the `browserAutoSignIn` setting). */
    autoSignIn?: () => boolean;
    /** The computer host, for the worker steps of a saved-login fill the core runs. */
    savedLoginWorker?: SavedLoginWorkerPort;
    /** Sites may ask to connect a HID device (the `browserHidDevices` setting). */
    hidDevices?: () => boolean;
    /** The saved site-permission defaults and exceptions, and where a
     *  person's "remember" answer in the pane is kept. */
    permissionPolicy?: BrowserPermissionPolicyStore;
    /** Where the on/off and profile of the automatic cookie import are kept (the
     *  desktop settings store); without it the feature does not exist. */
    cookieAutoImportSettings?: CookieAutoImporterDeps['settings'];
    /** The WebRTC live view: a signal to one paired client, through the
     *  service, and where the sender renderer's page is. Absent: JPEG only. */
    remoteWebrtc?: {
      sendSignal(clientId: string, signal: RemoteWebrtcDesktopSignal): Promise<unknown>;
      senderPage: RemoteWebrtcSenderPage;
      /** Whole-PC screen sources (Windows); absent: browser sources only. */
      screens?: Omit<RemoteScreenSourcesDeps, 'sink' | 'log'>;
    };
  }
): BrowserHost {
  // Bound once the host exists; the streams' taps reach it through these.
  let webrtc: RemoteWebrtcHost | null = null;
  let screens: RemoteScreenSources | null = null;
  let disposeSender = (): void => undefined;
  let partitionReady = false;
  let activateCookieAutoImport = (): void => {
    partitionReady = true;
  };
  const base = createBrowserHostFoundation(window, {
    remoteSession: options.remoteSession,
    onDiagnostic: options.onDiagnostic,
    requestApproval: options.requestApproval,
    onRendererEvent: options.onRendererEvent,
    conversationsOver: options.separateWindows?.over,
    hidDevices: options.hidDevices,
    permissionPolicy: options.permissionPolicy,
    onPartitionReady: () => activateCookieAutoImport(),
    onSignInsImported: (imported) => void handedOver.signInsImported(imported),
  });
  const { state, sessions, views, cdp, display, sendToRenderer } = base;
  const { lifecycle, nativeViews, fullscreen, taskLifecycle, retainGuest, stopPageDrags } = createBrowserHostPages({
    window,
    base,
    onGuest: (guest) => {
      options.onGuest?.(guest);
      shown.remoteTabs.observe(guest);
      base.engineLane.guestAppeared(guest);
      // An agent command waiting on this page ends unsent when it closes (the engine lane's lease does the same).
      guest.once('destroyed', () => agent.releasePage(state.pageId(guest)));
    },
    interruptForLocal: (command, reason, pointer) => {
      const leases = base.engineLane.localPage.isEngineMode() ? base.engineLane.localPage.leases : undefined;
      if (pointer !== undefined) {
        // A press holds the page until its release, as a press in the pane does.
        const ended = () => undefined;
        if (leases && command.tab) {
          void leases
            .executeLocal(command.tab, async () => undefined, { takeover: true, held: pointer, reason })
            .catch(ended);
        } else {
          void agent.executeLocal(command, async () => undefined, { takeover: true, held: pointer }).catch(ended);
        }
        return;
      }
      if (leases && command.tab) {
        leases.onUserInput(command.tab, reason);
      } else {
        agent.interruptForLocal(command);
      }
    },
  });
  const tools = createBrowserCommandToolkit({
    state,
    cdp,
    documents: base.documents,
    settle: base.settle,
    sessions,
    downloadsForSession: base.partition.downloadLedger.downloadsForSession,
    partitionSession: () => base.partition.session,
    urlPolicy: base.urlPolicy,
    sendToRenderer,
    beginViewportChange: (guest) => shown.pageSurface.beginViewportChange(guest),
    onOwnMetrics: (guest) => shown.remoteDrive.emulated(guest),
    onMetricsCleared: (guest) => shown.remoteDrive.cleared(guest),
    whilePictured: base.display.power.picture,
  });
  const newTabs = createNewTabWaiters();
  const emulationOwner = createBrowserEmulationOwner({
    configure: (guest, command, signal) => tools.emulation.configureEmulation(guest, command, signal),
  });
  const shown = createBrowserHostPresentation({
    emulationOwner,
    onTabCreated: newTabs.created,
    base,
    lifecycle,
    tools,
    retainGuest,
    chooseBrowserFiles: options.chooseBrowserFiles,
    publishRemoteFrame: options.publishRemoteFrame,
    publishRemoteTabs: options.publishRemoteTabs,
    onStreamedPageChanged: options.onStreamedPageChanged,
    remoteMedia: {
      geometryChanged: (sessionId, geometry) =>
        webrtc?.geometryChanged(remoteWebrtcSourceKey({ kind: 'browser', sessionId }), geometry),
      captured: (sessionId, picture) => webrtc?.frame(remoteWebrtcSourceKey({ kind: 'browser', sessionId }), picture),
    },
    onDiagnostic: options.onDiagnostic,
  });
  const agent = createBrowserHostAgent({
    hostId: options.hostId,
    base,
    tools,
    lifecycle,
    tabs: shown.tabs,
    taskLifecycle,
    retainGuest,
    onDiagnostic: options.onDiagnostic,
    autoSignInEnabled: options.autoSignIn,
    savedLoginWorker: options.savedLoginWorker,
    engine: base.engineLane.fill,
    forwardBridgeCommand: options.forwardBridgeCommand,
    pageSettled: (sessionId) => handedOver.settled(sessionId),
  });

  const userReclaimTimer = setInterval(() => {
    lifecycle.reclaimIdleBackgroundPages();
    reclaimIdleUserSessions({
      sessions,
      power: display.power,
      isBackgroundBusy: base.isBackgroundBusy,
      holdsPage: (guest, sessionId) => state.holdsUnfinishedWork(guest, sessions.turnLive(sessionId)),
      downloading: (sessionId) => base.partition.downloadLedger.hasActiveDownload(sessionId),
      unload: (sessionId) => browserHost.releaseSession(sessionId, { restore: true }),
    });
  }, BACKGROUND_RECLAIM_INTERVAL_MS);
  userReclaimTimer.unref?.();

  const handedOver = createHostHandedOverPages({
    base,
    tabs: shown.tabs,
    lifecycle,
    retainGuest,
    changed: (sessionId, takeover) => options.onTakeoverChanged?.(sessionId, takeover),
  });

  // Chrome's cookies are read from the Windows profile, so only Windows has it.
  const reportCookieAutoImportError = (error: unknown): void => {
    options.onDiagnostic?.('browser-cookie-auto-import-failed', {
      error: error instanceof Error ? error.message : String(error),
    });
  };
  const cookieAutoImport =
    options.cookieAutoImportSettings && process.platform === 'win32'
      ? createCookieAutoImporter({
          profileImporter: base.profileImporter,
          settings: options.cookieAutoImportSettings,
          onError: reportCookieAutoImportError,
        })
      : null;
  void cookieAutoImport?.start({ deferRun: true }).catch(reportCookieAutoImportError);
  activateCookieAutoImport = () => {
    void cookieAutoImport?.activate().catch(reportCookieAutoImportError);
  };
  if (partitionReady) activateCookieAutoImport();

  const nativeFallback =
    nativeViews &&
    createNativeFallback({
      app,
      views: nativeViews,
      picture: (viewer) => shown.presentationReads.read(viewer),
      ended: (viewer) => display.setNativeShown(viewer, null),
      log: options.onDiagnostic,
    });
  const { partClosed, ...displayMethods } = createBrowserHostDisplayMethods({
    sessions,
    views,
    displayTextures: base.displayTextures,
    presentationReads: shown.presentationReads,
    pageSurface: shown.pageSurface,
    remoteDrive: shown.remoteDrive,
    nativeViews,
    nativeFallback,
    fullscreen,
    display,
    pageIdentity: base.pageIdentity.store,
    pagePreviews: base.pageIdentity.previews,
  });
  views.onMoved((_sessionId, _guests, ended) => {
    if (ended) partClosed(ended);
  });

  const browserHost: BrowserHost = {
    ...displayMethods,
    browserPageControl: createBrowserLocalPageControl({
      currentGuest: views.currentGuest,
      sessionOf: views.sessionOf,
      state,
      retainGuest,
      personActs: display.power.personActs,
      queue: {
        executeLocal: agent.executeLocal,
        interruptForLocal: agent.interruptForLocal,
        holdLocal: agent.holdLocal,
      },
      control: shown.pageSurface.control,
      bounded: cdp.bounded,
      engine: base.engineLane.localPage,
    }),
    releaseSession: createBrowserSessionRelease({
      display,
      remote: shown.remote,
      presentationReads: shown.presentationReads,
      nativeViews,
      releaseLocal: agent.releaseLocal,
      pageSurface: shown.pageSurface,
      lifecycle,
      taskLifecycle,
      downloadLedger: base.partition.downloadLedger,
      sendToRenderer,
      remoteTabs: shown.remoteTabs,
    }),
    forgetSuspendedSession: (sessionId) => lifecycle.forgetSuspendedSession(browserSessionId(sessionId)),
    ensurePartitionSession: () => base.partition.session,
    partitionReady: () => base.ensurePartitionReady(),
    pageRetention: (now = Date.now()) => collectPageRetention(base, now),
    watchNewTab: newTabs.watch,
    remoteWebrtcSignal: async (clientId, signal, iceServers) => {
      if (!webrtc) throw new Error('Remote WebRTC is unavailable.');
      await webrtc.signal(clientId, signal, iceServers);
    },
    remoteWebrtcViewerLeft: (clientId, sourceKey) => webrtc?.viewerLeft(clientId, sourceKey),
    stopRemoteScreens: () => screens?.stopForQuit() ?? Promise.resolve(),
    browserPanelShown: (viewer, shown, sender, pane) => {
      views.panelShown(viewer, shown);
      // A window that closed took its panes with it (panel-fold watches the sender).
      if (!views.isGone(viewer)) lifecycle.panelShown(views.sessionOf(viewer), shown, sender, pane);
    },
    captureTakeoverPage: (sessionId, takeover) => void handedOver.capture(sessionId, takeover),
    openTakeoverPage: (sessionId, takeover) => handedOver.open(sessionId, takeover),
    endTakeoverPage: (sessionId, id, done) => handedOver.end(sessionId, id, done),
    ...createBrowserProfileHostMethods({
      profileImporter: base.profileImporter,
      cookieAutoImport,
      signIns: base.signIns,
      vault: base.vault,
      linkedSignIns: base.linkedSignInStore,
      liveGuest: (viewer) => views.currentGuest(viewer) ?? sessions.liveGuest(viewer),
      fillCredentialInGuest: (guest, credential, signal, boundUrl) =>
        tools.credentialFill.fillCredentialInGuest(guest, credential, signal, boundUrl),
      fillBoundLogin: agent.loginFill,
      sendToRenderer,
      publishRemoteImportProgress: options.publishRemoteImportProgress,
      onDiagnostic: options.onDiagnostic,
    }),
    ...createBrowserRemoteHostMethods({
      remote: shown.remote,
      remoteTabs: shown.remoteTabs,
      display,
      sessions,
      state,
      viewerOf: views.viewerOf,
      queue: {
        executeSerialized: agent.executeSerialized,
        executeLocal: agent.executeLocal,
        interruptForLocal: agent.interruptForLocal,
      },
      engine: base.engineLane.localPage,
      host: () => browserHost,
    }),
    /** The command path the loopback bridge serves, for the protocol host channel. */
    commandRunner: agent.bridge.runner,
    hostRole: () => ({
      runner: agent.bridge.runner,
      view: {
        remoteBrowserStream: (sessionId, streamOptions) => browserHost.remoteBrowserStream(sessionId, streamOptions),
        remoteBrowserControl: (sessionId, control) => browserHost.remoteBrowserControl(sessionId, control),
        streamedPage: (sessionId) => shown.remote.streamedPage(sessionId),
      },
      tabs: { remoteTabsWatch: (on) => browserHost.remoteTabsWatch(on) },
      remote: (method, args) => runBrowserRemoteRequest(browserHost, method, args),
      liveControl: { resize: shown.remote.resize, widenVideo: shown.remote.widenVideo },
      surfaces: { onSurfaceChanged: (listener) => lifecycle.onSurfaceChanged(listener) },
      engine: {
        base,
        tools,
        lifecycle,
        tabs: shown.tabs,
        taskLifecycle,
        signIn: agent.signIn,
        drivePage: agent.drivePage,
        emulation: emulationOwner,
        traceDirectory: () => join(app.getPath('userData'), 'browser-traces'),
        processMemoryMb: guestProcessMemoryMb,
      },
    }),
    ...createBrowserHostLifecycleMethods({
      bridge: agent.bridge,
      remoteTabs: shown.remoteTabs,
      userReclaimTimer,
      stopFollowingScale: shown.stopFollowingScale,
      lists: shown.lists,
      stopPageDrags: () => {
        stopPageDrags();
        nativeFallback?.dispose();
      },
      presentationReads: shown.presentationReads,
      stopSessionAutosave: base.stopSessionAutosave,
      sessionStore: base.sessionStore,
      pagePreviews: base.pageIdentity.previews,
      pageIdentityFile: base.pageIdentity.file,
      cookieJar: base.cookieJar,
      partition: base.partition,
      visibleGuests: () => sessions.visibleGuests(),
      detach: (guest) => cdp.detach(guest),
      lifecycle,
    }),
  };
  if (options.remoteWebrtc) {
    ({ webrtc, screens, disposeSender } = attachRemoteWebrtc({
      remoteWebrtc: options.remoteWebrtc,
      onDiagnostic: options.onDiagnostic,
      remote: shown.remote,
      browserHost,
    }));
  }
  const stopParts =
    options.separateWindows &&
    followBrowserParts(views, options.separateWindows, (contentsId) => {
      const contents = webContents.fromId(contentsId);
      return contents ? BrowserWindow.fromWebContents(contents) : null;
    });
  // A released session or a disposed host never creates the tabs still asked for.
  const { releaseSession, dispose } = browserHost;
  browserHost.releaseSession = (sessionId, releaseOptions) => {
    newTabs.cancelSession(sessionId);
    releaseSession(sessionId, releaseOptions);
  };
  browserHost.dispose = async () => {
    stopParts?.();
    cookieAutoImport?.stop();
    newTabs.cancelAll();
    handedOver.dispose();
    // Screen sessions first, under the quit budget: their input is released
    // before the viewers and the sender go.
    const screensStopped = screens?.dispose();
    webrtc?.dispose();
    disposeSender();
    await Promise.all([screensStopped, dispose()]);
  };
  return browserHost;
}
