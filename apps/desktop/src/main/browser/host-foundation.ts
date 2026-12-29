import type { WebContents } from 'electron';
import { join } from 'node:path';
import { app, type BrowserWindow, sharedTexture, webContents } from 'electron';

import { DESKTOP_IPC } from '../../shared/contract';
import type { EngineContext } from '../host/browser-engine/context';
import type { Leases } from '../host/browser-engine/lease';
import { createInterceptTable } from '../host/browser-engine/session';
import { createBrowserActionApproval, type BrowserApprovalRequest } from './action-approval';
import { requestBrowserApproval } from './approval-dialog';
import { createBrowserSessionStore, watchBrowserSessionCookies } from './browser-session-store';
import { createBrowserGuestCdp } from './cdp';
import type { EngineEventSink } from './cdp-event-router';
import { ACTION_SETTLE_DOM_TIMEOUT_MS, ACTION_SETTLE_LOAD_TIMEOUT_MS, ACTION_SETTLE_QUIET_MS } from './host-types';
import { createBrowserCookieJar } from './cookie-jar';
import { createBrowserDisplayTextures } from './display-textures';
import { createBrowserDisplayTracking } from './display-tracking';
import { createBrowserDocuments } from './documents';
import { browserLoadId, BrowserGuestStateStore } from './host-state';
import { createBrowserHostPageIdentity } from './host-page-identity';
import { browserUrlPolicyFromEnvironment } from './host-policy';
import { createBrowserIntercept } from './intercept';
import { createBrowserLeaveConfirmation } from './leave-confirmation';
import { createBrowserLinkedSignIns } from './linked-sign-in';
import { LinkedSignInStore } from './linked-sign-in-store';
import { createBrowserPartition } from './partition';
import { browserOpenRequest } from './page-reveal';
import { giveBrowserPageWindow, setBrowserPageActivity } from './page-hosts';
import { pageRests } from './page-rest';
import { type ConversationsOver, createBrowserPartViews } from './part-views';
import type { BrowserPermissionPolicyStore } from './permissions';
import type { FillEngine } from './credential-autofill';
import { CredentialVault } from './credential-vault';
import { BrowserProfileImportService, defaultNativeBrowserImporterPath, type ImportedSignIns } from './profile-import';
import { redactBrowserText } from './redaction';
import { noteRemoteSiteChange } from './remote-page-pictures';
import { BrowserSessionRegistry, DEFAULT_BROWSER_SESSION_ID } from './session-registry';
import { createBrowserSignIns } from './signed-in-sites';
import { createBrowserSettle } from './settle';
import { createBrowserUrlAdmission } from './url-admission';
import type { BrowserUrlPolicy } from './url-policy';
import { browserPageGuardScripts } from './webrtc-guard';

type Diagnostic = (event: string, data: Record<string, unknown>) => void;

/** Chromium drops session cookies with the process, so the host carries them across a restart itself. */
function createBrowserRestartState(
  partition: Electron.Session,
  cookieJar: ReturnType<typeof createBrowserCookieJar>,
  onDiagnostic?: Diagnostic
) {
  const sessionStore = createBrowserSessionStore({
    cookies: cookieJar,
    directory: join(app.getPath('userData'), 'browser-state'),
  });
  const restored: Promise<void> = sessionStore.restore().then(
    () => undefined,
    (error) => {
      onDiagnostic?.('browser-session-restore-failed', {
        error: redactBrowserText((error as Error).message || String(error)),
      });
    }
  );
  const stopAutosave = sessionStore.startAutosave();
  const stopWatching = watchBrowserSessionCookies(partition.cookies, sessionStore, cookieJar);
  return {
    sessionStore,
    restored,
    stopSessionAutosave: () => {
      stopAutosave();
      stopWatching();
    },
  };
}

/** "로그인 유지 중인 사이트" over the partition: per-site sign-out and the full
 *  wipe, which also deletes what was imported from Chrome. */
export function createPartitionSignIns(
  partition: Electron.Session,
  cookieJar: ReturnType<typeof createBrowserCookieJar>,
  profileImporter: Pick<BrowserProfileImportService, 'clearImportedData' | 'withCookieMutation' | 'withSiteSignOut'>,
  sessionStore: Pick<ReturnType<typeof createBrowserSessionStore>, 'withSnapshotInvalidated'>,
  vault: Pick<CredentialVault, 'pauseOrigin'>
) {
  return createBrowserSignIns({
    cookies: cookieJar,
    clearOriginStorage: (origin) =>
      partition.clearStorageData({
        origin,
        // Electron 43 dropped 'websql' along with Chromium's WebSQL.
        storages: ['filesystem', 'indexdb', 'localstorage', 'shadercache', 'serviceworkers', 'cachestorage'],
      }),
    clearAllStorage: async () => {
      await partition.clearStorageData();
      await partition.clearCache();
      await partition.clearAuthCache();
    },
    clearImportedData: () => profileImporter.clearImportedData(),
    withCookieMutation: (work) => profileImporter.withCookieMutation(() => sessionStore.withSnapshotInvalidated(work)),
    withSiteSignOut: (site, work) =>
      profileImporter.withSiteSignOut(site, () => sessionStore.withSnapshotInvalidated(work, site)),
    pauseAutoSignIn: (site) => vault.pauseOrigin(site),
  });
}

/** A JavaScript dialog pauses its whole renderer process, so every page that
 *  process hosts (typically a same-site popup and its opener) waits on it.
 *  The process, not the opener link, decides: a cross-site popup runs elsewhere. */
function sameProcessGuests(guest: WebContents): WebContents[] {
  const pid = guest.isDestroyed() ? 0 : guest.getOSProcessId();
  if (pid <= 0) return [];
  return webContents
    .getAllWebContents()
    .filter((other) => other !== guest && !other.isDestroyed() && other.getOSProcessId() === pid);
}

/** The persistent partition and what lives on it across restarts, created only
 *  when Browser Use is first used so an unused feature never initializes the
 *  Chromium StoragePartition at startup. */
function createBrowserHostStorage(
  windowSession: Electron.Session,
  state: BrowserGuestStateStore,
  sessions: BrowserSessionRegistry,
  urls: ReturnType<typeof createBrowserUrlAdmission>,
  onDiagnostic?: Diagnostic,
  hidDevices?: () => boolean,
  permissionPolicy?: BrowserPermissionPolicyStore,
  onPartitionReady?: () => void,
  onSignInsImported?: (imported: ImportedSignIns) => void,
  onCapture?: (guest: WebContents, on: boolean) => void
) {
  const vault = new CredentialVault({ userDataDirectory: app.getPath('userData') });
  const linkedSignInStore = new LinkedSignInStore({ userDataDirectory: app.getPath('userData') });
  // Linked sign-in memory (linked-sign-in.ts): the tabs' OAuth round trips.
  const linkedSignIns = createBrowserLinkedSignIns({
    store: linkedSignInStore,
    ref: (guest, ref) => {
      const refs = state.peek(guest)?.refSet;
      const found = refs?.refs.get(ref);
      return refs && found
        ? { name: found.name, url: refs.url, role: found.role, sensitive: found.sensitive === true }
        : null;
    },
    pageId: (guest) => state.pageId(guest),
    onError: (error) =>
      onDiagnostic?.('browser-linked-sign-in-failed', {
        error: redactBrowserText((error as Error).message || String(error)),
      }),
  });

  type RealPartitionStorage = {
    partition: ReturnType<typeof createBrowserPartition>;
    cookieJar: ReturnType<typeof createBrowserCookieJar>;
    sessionStore: ReturnType<typeof createBrowserSessionStore>;
    partitionReady: Promise<void>;
    stopSessionAutosave: () => void;
    signIns: ReturnType<typeof createPartitionSignIns>;
  };

  let created: RealPartitionStorage | null = null;
  let disposed = false;

  const ensure = (): RealPartitionStorage => {
    if (created) return created;
    const partition = createBrowserPartition({
      windowSession,
      hidDevices,
      permissionPolicy,
      onCapture,
      guestForFrame: (frame) => webContents.fromFrame(frame),
      assertResolvedResourceUrlAllowed: urls.assertResolvedResourceUrlAllowed,
      downloadsDirectory: () => app.getPath('downloads'),
      sessionIdForGuest: (guest) => sessions.sessionIdForGuest(guest),
      defaultSessionId: DEFAULT_BROWSER_SESSION_ID,
      // A form_post callback's fields, for linked sign-in's state check.
      onNavigationPost: (webContentsId, url, chunks) => linkedSignIns.navigationPost(webContentsId, url, chunks),
      onRequestRefused: (webContentsId, url, reason) => {
        const guest = webContentsId === undefined ? null : webContents.fromId(webContentsId);
        if (guest) state.recordRefusedRequest(guest, url, reason);
      },
    });
    const cookieJar = createBrowserCookieJar(partition.session);
    const { sessionStore, restored, stopSessionAutosave } = createBrowserRestartState(
      partition.session,
      cookieJar,
      onDiagnostic
    );
    const signIns = createPartitionSignIns(partition.session, cookieJar, profileImporter, sessionStore, vault);
    const next: RealPartitionStorage = {
      partition,
      cookieJar,
      sessionStore,
      partitionReady: restored,
      stopSessionAutosave,
      signIns,
    };
    created = next;
    if (!disposed) onPartitionReady?.();
    return next;
  };

  const profileImporter = new BrowserProfileImportService({
    userDataDirectory: app.getPath('userData'),
    temporaryDirectory: app.getPath('temp'),
    partition: () => ensure().partition.session,
    cookieJar: () => ensure().cookieJar,
    nativeImporterPath: defaultNativeBrowserImporterPath(),
    onSignInsImported,
  });

  const lazyDelegate = <T extends object>(resolve: () => T, overrides?: Partial<Record<keyof T, unknown>>): T =>
    new Proxy({} as T, {
      get(_target, prop) {
        if (overrides && Object.hasOwn(overrides, prop)) return overrides[prop as keyof T];
        const target = resolve();
        const value = Reflect.get(target, prop, target);
        return typeof value === 'function' ? value.bind(target) : value;
      },
    });

  const permissions: ReturnType<typeof createBrowserPartition>['permissions'] = {
    install: (s) => ensure().partition.permissions.install(s),
    uninstall: (s) => created?.partition.permissions.uninstall(s),
    refused: (origin, engineName) => (created ? created.partition.permissions.refused(origin, engineName) : false),
    pending: (guest) => (created ? created.partition.permissions.pending(guest) : undefined),
    answer: (guest, id, allow, deviceId, remember) =>
      created ? created.partition.permissions.answer(guest, id, allow, deviceId, remember) : false,
  };

  const downloadLedger: ReturnType<typeof createBrowserPartition>['downloadLedger'] = {
    onWillDownload: (event, item, guest) => ensure().partition.downloadLedger.onWillDownload(event, item, guest),
    downloadsForSession: (sessionId) =>
      created ? created.partition.downloadLedger.downloadsForSession(sessionId) : [],
    hasActiveDownload: (sessionId) => (created ? created.partition.downloadLedger.hasActiveDownload(sessionId) : false),
    release: (sessionId) => created?.partition.downloadLedger.release(sessionId),
  };

  const partition: ReturnType<typeof createBrowserPartition> = {
    get session() {
      return ensure().partition.session;
    },
    downloadLedger,
    permissions,
    dispose() {
      disposed = true;
      created?.partition.dispose();
    },
  };

  const cookieJar = lazyDelegate(() => ensure().cookieJar, {
    dispose: () => (created ? created.cookieJar.dispose() : Promise.resolve()),
  });

  const sessionStore = lazyDelegate(() => ensure().sessionStore, {
    save: () => (created ? created.sessionStore.save() : Promise.resolve()),
  });

  const stopSessionAutosave = (): void => {
    created?.stopSessionAutosave();
  };

  const ensurePartitionReady = (): Promise<void> => ensure().partitionReady;
  const signIns = lazyDelegate(() => ensure().signIns);

  return {
    partition,
    cookieJar,
    sessionStore,
    ensurePartitionReady,
    stopSessionAutosave,
    profileImporter,
    vault,
    linkedSignInStore,
    linkedSignIns,
    signIns,
  };
}

/** What one protocol connection's engine lane hands the browser while the connection is up
 *  (host/browser-engine/index.ts installBrowserEngine). */
interface EngineLaneBinding {
  ctx: EngineContext;
  leases: Leases;
  /** Where the CDP event router sends a page's events. */
  sink: EngineEventSink;
  /** A page appeared: its facts are followed from now on. */
  guestAppeared(guest: WebContents): void;
  /** The page was shown, hidden or moved: its facts are re-read. */
  visibilityChanged(guest: WebContents): void;
}

function createEngineLane() {
  let bound: EngineLaneBinding | null = null;
  const current = (): EngineLaneBinding => {
    if (!bound) throw new Error('The browser engine lane is not connected.');
    return bound;
  };
  /** The router's sink: events go to the connection's lane, and nowhere without one. */
  const sink: EngineEventSink = {
    active: () => bound?.sink.active() ?? false,
    carries: (method) => bound?.sink.carries(method) ?? false,
    forward: (guest, method, params, sessionId) => bound?.sink.forward(guest, method, params, sessionId),
  };
  /** What a secret or saved-login fill holds its call to the core's page state by. */
  const fill: FillEngine = {
    isEngineMode: () => bound?.ctx.isEngineMode() ?? false,
    page: (pageId) => bound?.ctx.page(pageId),
    facts: (pageId) => current().ctx.events.facts(pageId),
  };
  /** What the person's input on the pane is served by while the core drives the browser. The lease store is
   *  read at each input: a new connection makes a new one. */
  const localPage = {
    isEngineMode: (): boolean => bound?.ctx.isEngineMode() ?? false,
    get leases(): Leases {
      return current().leases;
    },
  };
  return {
    sink,
    fill,
    localPage,
    /** Binds the connection's lane; the returned function unbinds it (only while it is still the bound one). */
    bind(binding: EngineLaneBinding): () => void {
      bound = binding;
      return () => {
        if (bound === binding) bound = null;
      };
    },
    guestAppeared: (guest: WebContents): void => bound?.guestAppeared(guest),
    visibilityChanged: (guest: WebContents): void => bound?.visibilityChanged(guest),
  };
}

/** CDP over the guest state, with the document readers and settle built on it. */
function createBrowserHostDevtools(
  state: BrowserGuestStateStore,
  urlPolicy: BrowserUrlPolicy,
  permissionRefused: (origin: string, name: string) => boolean
) {
  // The `intercept` command of the host's own path and the engine's `intercept` method each edit a table, and
  // the CDP fetch router reads both, so a rule from either takes effect.
  const intercept = createBrowserIntercept();
  const engineIntercept = createInterceptTable();
  const engineLane = createEngineLane();
  const cdp = createBrowserGuestCdp({
    state,
    permissionRefused,
    engine: engineLane.sink,
    needsWindow: giveBrowserPageWindow,
    interceptFetchPatterns: (guest) => [
      ...engineIntercept.interceptFetchPatterns(guest),
      ...intercept.interceptFetchPatterns(guest),
    ],
    matchInterceptRule: (guest, url, resourceType) =>
      engineIntercept.matchInterceptRule(guest, url, resourceType) ??
      intercept.matchInterceptRule(guest, url, resourceType),
    pageGuardScripts: () => browserPageGuardScripts(urlPolicy),
  });
  const documents = createBrowserDocuments({
    cdp,
    sessions: (guest) => state.for(guest).cdpSessions,
  });
  const settle = createBrowserSettle({
    diagnostics: (guest) => state.for(guest),
    evaluate: cdp.evaluate,
    renderCheckpoint: documents.renderCheckpoint,
    pageText: documents.pageText,
    quietMs: ACTION_SETTLE_QUIET_MS,
    domTimeoutMs: ACTION_SETTLE_DOM_TIMEOUT_MS,
    loadTimeoutMs: ACTION_SETTLE_LOAD_TIMEOUT_MS,
  });
  return { intercept, engineIntercept, engineLane, cdp, documents, settle };
}

/** Whether this PC's window shows a page as a view of its own rather than as a picture of it. Windows does;
 *  `MIXDOG_BROWSER_NATIVE_VIEW` says otherwise, either way. */
export function browserNativeView(env = process.env, platform = process.platform): boolean {
  const wanted = String(env.MIXDOG_BROWSER_NATIVE_VIEW || '');
  return wanted ? /^(?:1|true|yes)$/i.test(wanted) : platform === 'win32';
}

function createBrowserHostTextures(
  views: Pick<ReturnType<typeof createBrowserPartViews<BrowserWindow>>, 'windowOf' | 'sessionOf'>,
  state: BrowserGuestStateStore
) {
  return createBrowserDisplayTextures({
    document: (guest) => browserLoadId(state, guest),
    importTexture: (texture, released) =>
      sharedTexture.importSharedTexture({
        textureInfo: texture.textureInfo,
        allReferencesReleased: released,
      }),
    send: async (texture, viewer, id) => {
      const window = views.windowOf(viewer);
      if (!window || window.isDestroyed()) throw new Error('Browser page changed during capture.');
      await sharedTexture.sendSharedTexture(
        {
          frame: window.webContents.mainFrame,
          importedSharedTexture: texture,
        },
        views.sessionOf(viewer),
        id
      );
    },
  });
}

export type BrowserHostFoundation = ReturnType<typeof createBrowserHostFoundation>;

export function createBrowserHostFoundation(
  window: BrowserWindow,
  options: {
    /** The session's work runs on a remote server (ssh window), not this PC. */
    remoteSession: boolean;
    onRendererEvent?: (channel: string, ...args: unknown[]) => void;
    conversationsOver?: ConversationsOver;
    onDiagnostic?: Diagnostic;
    requestApproval?: (request: BrowserApprovalRequest, signal?: AbortSignal) => Promise<boolean>;
    /** Sites may ask to connect a HID device (the `browserHidDevices` setting). */
    hidDevices?: () => boolean;
    /** The saved site-permission defaults and exceptions. */
    permissionPolicy?: BrowserPermissionPolicyStore;
    /** Runs once when the browser partition is first created on demand. */
    onPartitionReady?: () => void;
    /** An import from Chrome changed cookies here. */
    onSignInsImported?: (imported: ImportedSignIns) => void;
  }
) {
  const state = new BrowserGuestStateStore(sameProcessGuests);
  const approvals = createBrowserActionApproval({
    ask: options.requestApproval || ((request, signal) => requestBrowserApproval(window, request, signal)),
    confirmActions: process.env.MIXDOG_BROWSER_CONFIRM_ACTIONS,
    denyActions: process.env.MIXDOG_BROWSER_DENY_ACTIONS,
    confirmSubmit: !/^(?:0|false|no|off)$/i.test(String(process.env.MIXDOG_BROWSER_CONFIRM_SUBMIT || '').trim()),
  });
  const sessions = new BrowserSessionRegistry(options.onDiagnostic);
  /** To the page of one window, the main one or a part's. */
  const sendToWindow = (target: BrowserWindow, channel: string, ...args: unknown[]): void => {
    if (target.isDestroyed() || target.webContents.isDestroyed()) return;
    target.webContents.send(channel, ...args);
  };
  const views = createBrowserPartViews<BrowserWindow>({
    sessions,
    pageId: (guest) => state.pageId(guest),
    mainWindow: window,
    over: options.conversationsOver,
    emptied: (sessionId, target) =>
      sendToWindow(target, DESKTOP_IPC.browserOpenRequested, browserOpenRequest(sessionId, 'hide')),
    raise: (target) => {
      if (target.isDestroyed()) return;
      if (target.isMinimized()) target.restore();
      target.show();
      target.focus();
    },
  });
  /** Foreground gestures serialize together; named background pages get their
   *  own queues so independent research tabs can actually run concurrently. */
  const commandChains = new Map<string, Promise<unknown>>();
  const isBackgroundBusy = (sessionId: string, name: string) =>
    commandChains.has(`session:${sessionId}:background:${name}`);
  /** Read-only commands observe without changing the page, so they run
   *  together; a write waits for the previous write AND every in-flight read. */
  const pendingReads = new Map<string, Set<Promise<unknown>>>();
  /** Whether a command is queued or running on the session's visible pages. */
  const isForegroundBusy = (sessionId: string) => {
    const key = `session:${sessionId}:foreground`;
    return commandChains.has(key) || (pendingReads.get(key)?.size ?? 0) > 0;
  };
  /** The single edge to the display client: a window already torn down simply
   *  stops hearing about browser state, and never fails the work reporting it. */
  const sendToRenderer = (channel: string, ...args: unknown[]): void => {
    options.onRendererEvent?.(channel, ...args);
    if (window.isDestroyed() || window.webContents.isDestroyed()) return;
    window.webContents.send(channel, ...args);
  };

  const urlPolicy = browserUrlPolicyFromEnvironment({ remote: options.remoteSession });
  const urls = createBrowserUrlAdmission({ policy: urlPolicy });
  const nativeView = browserNativeView();
  const storage = createBrowserHostStorage(
    window.webContents.session,
    state,
    sessions,
    urls,
    options.onDiagnostic,
    options.hidDevices,
    options.permissionPolicy,
    options.onPartitionReady,
    options.onSignInsImported,
    (guest, on) => display.power.captures(guest, on)
  );
  const devtools = createBrowserHostDevtools(state, urlPolicy, storage.partition.permissions.refused);
  const displayTextures = createBrowserHostTextures(views, state);
  const trackedDisplay = createBrowserDisplayTracking(sessions, (guest, activity) => {
    // An offscreen page rests by its painting (page-power): it is never hidden.
    const hides = !guest.isOffscreen();
    // Whether the page is told that it is hidden (preload/browser-rest.ts).
    if (hides && activity === 'hidden') pageRests.set(guest, trackedDisplay.power.restsUnnoticed(guest));
    setBrowserPageActivity(guest, activity);
    // An emulated focus keeps Chromium drawing a hidden page.
    if (hides) devtools.cdp.emulateFocus(guest, activity !== 'hidden');
  });
  // A page shown or hidden changes its facts (`visible`): the engine lane re-reads them. One shown or driven paints.
  const display: typeof trackedDisplay = {
    ...trackedDisplay,
    power: {
      ...trackedDisplay.power,
      drive(guest) {
        pageIdentity.painting(guest);
        return trackedDisplay.power.drive(guest);
      },
    },
    setPanelActive(guest, active, pixels = active) {
      trackedDisplay.setPanelActive(guest, active, pixels);
      devtools.engineLane.visibilityChanged(guest);
      if (active) pageIdentity.painting(guest);
    },
    setNativeShown(viewer, guest) {
      trackedDisplay.setNativeShown(viewer, guest);
      if (views.isGone(viewer)) return;
      for (const page of sessions.visibleGuests(views.sessionOf(viewer))) devtools.engineLane.visibilityChanged(page);
      if (guest) pageIdentity.painting(guest);
    },
    setRemoteViewing(sessionId, viewing) {
      trackedDisplay.setRemoteViewing(sessionId, viewing);
      const guest = viewing && sessions.currentGuest(sessionId);
      if (guest) pageIdentity.painting(guest);
    },
  };
  const pageIdentity = createBrowserHostPageIdentity({
    partitionSession: () => storage.partition.session,
    directory: join(app.getPath('userData'), 'browser-state'),
    announce: (origin) => {
      sendToRenderer(DESKTOP_IPC.browserPageIdentityChanged, origin);
      noteRemoteSiteChange(origin, (url) => pageIdentity.store.lookup(url));
    },
  });
  const leave = createBrowserLeaveConfirmation();
  return {
    state,
    approvals,
    sessions,
    views,
    commandChains,
    isBackgroundBusy,
    isForegroundBusy,
    pendingReads,
    sendToRenderer,
    sendToWindow,
    urlPolicy,
    urls,
    nativeView,
    ...storage,
    ...devtools,
    displayTextures,
    display,
    pageIdentity,
    leave,
  };
}
