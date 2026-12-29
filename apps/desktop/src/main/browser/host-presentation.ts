import type { WebContents } from 'electron';
import { dialog, ipcMain, screen } from 'electron';

import { DESKTOP_IPC, type DesktopRemoteBrowserStreamFrame, type DesktopRemoteBrowserTab } from '../../shared/contract';
import { createDialogFolderMemory } from '../dialog-folder-memory';
import type { createBrowserGuestCdp } from './cdp';
import type { createBrowserCommandToolkit } from './command-toolkit';
import { createBrowserDisplayCapture } from './display-capture';
import type { createBrowserDisplayTracking } from './display-tracking';
import { browserSharedTextureRendering, type createBrowserGuestLifecycle } from './guest-lifecycle';
import type { BrowserGuestStateStore } from './host-state';
import type { BrowserHostFoundation } from './host-types';
import type { BrowserEmulationOwner } from './host-policy';
import { closePage, type createBrowserLeaveConfirmation } from './leave-confirmation';
import { createBrowserLocalPrompts } from './local-prompts';
import { type BrowserPageLists, createBrowserPageLists } from './page-lists';
import { browserPageGeometry, browserPageSize } from './page-geometry';
import { createBrowserPageSurface } from './page-surface';
import { createPageInputDispatcher } from './page-surface-control';
import { createBrowserPresentationReads } from './presentation-reads';
import { createBrowserRemoteControl } from './remote-control';
import { createBrowserRemoteDrive } from './remote-drive';
import type { BrowserRemoteControlHost } from './remote-stream';
import { createBrowserRemoteTabs } from './remote-tabs';
import { followBrowserDisplayScale } from './scale-follower';
import type { BrowserSessionRegistry } from './session-registry';
import { createBrowserSessionTabStrip } from './session-tab-strip';
import { createBrowserTabs } from './tabs';
import type { SessionTabStrip } from './tabs-close-result';
import type { createBrowserUrlAdmission } from './url-admission';
import type { BrowserUrlPolicy } from './url-policy';
import { createUserTakesPage } from './user-takes-page';

type Toolkit = ReturnType<typeof createBrowserCommandToolkit>;
type Lifecycle = ReturnType<typeof createBrowserGuestLifecycle>;
type Leave = ReturnType<typeof createBrowserLeaveConfirmation>;
type Cdp = ReturnType<typeof createBrowserGuestCdp>;
type Display = ReturnType<typeof createBrowserDisplayTracking>;
type Send = (channel: string, ...args: unknown[]) => void;

/** The agent's tab commands and the session tab strip over them. */
function createBrowserHostTabs(
  sessions: BrowserSessionRegistry,
  state: BrowserGuestStateStore,
  lifecycle: Lifecycle,
  leave: Leave,
  retainGuest: (guest: WebContents) => void,
  onCreate?: (sessionId: string, pageId: string, requestId?: string) => void
) {
  const tabs = createBrowserTabs({
    visibleGuests: (sessionId) => sessions.visibleGuests(sessionId),
    backgroundPages: (sessionId) => sessions.backgroundPages(sessionId),
    backgroundEntryByPageId: lifecycle.backgroundEntryByPageId,
    ensureOffscreen: lifecycle.ensureOffscreen,
    destroyBackgroundPage: lifecycle.destroyBackgroundPage,
    pageId: (guest) => state.pageId(guest),
    currentGuest: (sessionId) => sessions.currentGuest(sessionId),
    selectGuest: (sessionId, guest) => sessions.selectGuest(sessionId, guest),
    // The page closes before its window, so beforeunload can protect edits.
    closeGuest: (guest) => leave.request(guest, () => closePage(guest)),
  });
  const sessionTabs = createBrowserSessionTabStrip({
    tabs,
    currentGuest: (sessionId) => sessions.currentGuest(sessionId),
    agentFollow: {
      isPaused: (sessionId) => sessions.agentPage(sessionId)?.paused === true,
      pause: (sessionId) => sessions.pauseAgentFollow(sessionId),
      resume: (sessionId) => sessions.resumeAgentFollow(sessionId),
    },
    lifecycle,
    pageId: (guest) => state.pageId(guest),
    retainGuest,
    onCreate,
  });
  return { tabs, sessionTabs };
}

/** Remote control of a session's page for a paired client. */
function createBrowserHostRemoteControl(options: {
  sessionTabs: SessionTabStrip;
  prompts: ReturnType<typeof createBrowserLocalPrompts>;
  lists: BrowserPageLists;
  remoteDrive: ReturnType<typeof createBrowserRemoteDrive>;
  state: BrowserGuestStateStore;
  cdp: Cdp;
  urlPolicy: BrowserUrlPolicy;
  lifecycle: Lifecycle;
  sessions: BrowserSessionRegistry;
  display: Display;
  sendToRenderer: Send;
  retainGuest: (guest: WebContents) => void;
  leave: Leave;
  urls: ReturnType<typeof createBrowserUrlAdmission>;
  dispatchInput: Toolkit['dispatchInput'];
  dialogOwner: (guest: WebContents) => WebContents | null;
  publishRemoteFrame?: (frame: DesktopRemoteBrowserStreamFrame) => Promise<void>;
  remoteMedia?: Pick<BrowserRemoteControlHost, 'geometryChanged' | 'captured'>;
  onStreamedPageChanged?: (sessionId: string) => void;
}) {
  const { state, cdp, leave, urls } = options;
  const userTakesPage = createUserTakesPage({
    sessionIdForGuest: (guest) => options.sessions.sessionIdForGuest(guest),
    claimPage: options.lifecycle.claimPage,
    retain: options.retainGuest,
  });
  return createBrowserRemoteControl(
    {
      geometryChanged: options.remoteMedia?.geometryChanged,
      captured: options.remoteMedia?.captured,
      tabs: options.lists.closing(options.sessionTabs, (sessionId) => options.sessions.currentGuest(sessionId)),
      dialog: (guest) => options.prompts.describe(guest).dialog,
      list: (guest, viewport) => options.lists.describe(guest, 'client', viewport),
      drive: options.remoteDrive,
      state,
      cdp,
      urlPolicy: options.urlPolicy,
      ensureGuest: options.lifecycle.ensureGuest,
      currentGuest: (sessionId) => options.sessions.currentGuest(sessionId) ?? null,
      viewerChanged: (sessionId, active) => {
        // Lease expiry ends a stream without remoteBrowserStream(null), so the
        // power classification follows the stream lifecycle itself.
        options.display.setRemoteViewing(sessionId, active);
        options.sendToRenderer(DESKTOP_IPC.browserRemoteViewerChanged, { sessionId, active });
      },
      onUserControl: (guest, acts) => {
        userTakesPage(guest);
        if (!acts) return;
        state.personActed(guest);
        options.display.power.othersAct(guest);
      },
      leave,
      assertResolvedUrlAllowed: urls.assertResolvedUrlAllowed,
      dispatchPageInput: createPageInputDispatcher(
        {
          state,
          cdp,
          dispatchInput: options.dispatchInput,
          dialogOwner: options.dialogOwner,
          leave,
          lists: options.lists,
          urlPolicy: options.urlPolicy,
          assertUrl: urls.assertResolvedUrlAllowed,
        },
        'client'
      ),
      publishFrame: (frame) => options.publishRemoteFrame?.(frame) ?? Promise.resolve(),
    },
    { onStreamedPageChanged: options.onStreamedPageChanged }
  );
}

export function createBrowserHostPresentation(options: {
  base: Pick<
    BrowserHostFoundation,
    | 'sessions'
    | 'views'
    | 'state'
    | 'cdp'
    | 'leave'
    | 'display'
    | 'displayTextures'
    | 'urls'
    | 'urlPolicy'
    | 'sendToRenderer'
    | 'partition'
  >;
  lifecycle: Lifecycle;
  tools: Pick<Toolkit, 'emulation' | 'dispatchInput' | 'dialogs' | 'refActions'>;
  /** The one owner of a page's emulation (host-policy.ts): the pane preset goes through it. */
  emulationOwner: Pick<BrowserEmulationOwner, 'applyPane'>;
  retainGuest: (guest: WebContents) => void;
  /** A tab the session strip created, with its page id and the request that asked. */
  onTabCreated?: (sessionId: string, pageId: string, requestId?: string) => void;
  chooseBrowserFiles?: (multiple: boolean) => Promise<{ canceled: boolean; filePaths: string[] }>;
  publishRemoteFrame?: (frame: DesktopRemoteBrowserStreamFrame) => Promise<void>;
  publishRemoteTabs?: (tabs: DesktopRemoteBrowserTab[]) => Promise<void>;
  /** The WebRTC live view's taps on remote streams (geometry, pictures). */
  remoteMedia?: Pick<BrowserRemoteControlHost, 'geometryChanged' | 'captured'>;
  /** A streamed page's document or locked geometry changed, or its stream ended (`host/browser/page`). */
  onStreamedPageChanged?: (sessionId: string) => void;
  onDiagnostic?: (event: string, data: Record<string, unknown>) => void;
}) {
  const { lifecycle, tools } = options;
  const { sessions, views, state, cdp, leave, urls, display, sendToRenderer, urlPolicy } = options.base;
  // A streaming phone's viewport wins over the PC pane's size and preset; the
  // pane's come back when the phone stops (explicit stop or lapsed lease).
  const remoteDrive = createBrowserRemoteDrive({
    setGeometry: (guest, size, zoom) => pageSurface.setGeometry(guest, size, zoom),
    paneGeometry: (guest) => pageSurface.paneGeometry(views.viewerOf(guest) ?? ''),
    // The owner remembers the pane's viewport, so an agent `emulation` with overrides: null returns to it.
    emulate: async (guest, config) => {
      await options.emulationOwner.applyPane(guest, config);
    },
    fitMetrics: (guest, viewport) => tools.emulation.fitMetrics(guest, viewport),
    unfitMetrics: (guest) => tools.emulation.unfitMetrics(guest),
    pageSize: browserPageSize,
    capturing: (guest) => cdp.capturing(guest),
    drivingChanged: (sessionId, driving) =>
      sendToRenderer(DESKTOP_IPC.browserRemoteViewerChanged, {
        sessionId,
        active: display.isRemoteViewing(sessionId),
        driving,
      }),
  });
  // A page sharing this one's renderer whose dialog blocks it as well, in any
  // session. Those pages are presented and guarded like the dialog page
  // itself; only a view in the dialog page's own session shows and answers it.
  const dialogOwner = (guest: WebContents): WebContents | null => state.dialogOwner(guest);
  const { tabs, sessionTabs } = createBrowserHostTabs(
    sessions,
    state,
    lifecycle,
    leave,
    options.retainGuest,
    (sessionId, pageId, requestId) => {
      const guest = requestId ? sessions.currentGuest(sessionId) : null;
      if (guest) display.power.opensForAgent(guest);
      options.onTabCreated?.(sessionId, pageId, requestId);
    }
  );
  // The prompts a person answers, at the pane and on a paired client alike.
  const uploadFolder = createDialogFolderMemory();
  const prompts = createBrowserLocalPrompts({
    state,
    dialogs: tools.dialogs,
    uploads: tools.refActions,
    chooseFiles:
      options.chooseBrowserFiles ??
      (async (multiple, guest: WebContents) => {
        const result = await dialog.showOpenDialog(views.windowOfGuest(guest), {
          ...uploadFolder.startIn(),
          properties: multiple ? ['openFile', 'multiSelections'] : ['openFile'],
        });
        if (!result.canceled) uploadFolder.remember(result.filePaths[0]);
        return result;
      }),
    controller: (guest) => sessions.sessionIdForGuest(guest),
    leave,
    permissions: options.base.partition.permissions,
    onPersonControl: (owner, signal) => cdp.stopDriving(owner, signal),
  });
  const lists = createBrowserPageLists({
    ipc: ipcMain,
    partition: () => options.base.partition.session,
    state,
    press: tools.dispatchInput,
  });
  const remote = createBrowserHostRemoteControl({
    sessionTabs,
    prompts,
    lists,
    remoteDrive,
    state,
    cdp,
    urlPolicy,
    lifecycle,
    sessions,
    display,
    sendToRenderer,
    retainGuest: options.retainGuest,
    leave,
    urls,
    dispatchInput: tools.dispatchInput,
    dialogOwner,
    publishRemoteFrame: options.publishRemoteFrame,
    remoteMedia: options.remoteMedia,
    onStreamedPageChanged: options.onStreamedPageChanged,
  });
  const remoteTabs = createBrowserRemoteTabs({
    sessionIds: () => sessions.sessionIds(),
    liveGuest: (sessionId) => sessions.liveGuest(sessionId),
    publish: (tabs) => options.publishRemoteTabs?.(tabs) ?? Promise.resolve(),
  });
  // Fixed at startup: the live acceleration flag can flip after a GPU-crash
  // fallback while the capture path and window options do not.
  const sharedTextureRendering = browserSharedTextureRendering();
  const displayCapture = createBrowserDisplayCapture(sharedTextureRendering);
  const pageSurface = createBrowserPageSurface({
    ensureGuest: async (viewer, ensuring) => {
      if (views.emptied(viewer)) throw new Error('The browser page closed; its window is closing.');
      const guest = await lifecycle.ensureGuest(views.sessionOf(viewer), ensuring);
      return views.currentGuest(viewer) ?? guest;
    },
    currentGuest: views.currentGuest,
    sizes: views.has,
    agentPage: views.agentPage,
    userTouched: (viewer, guest) => lifecycle.claimPage(views.sessionOf(viewer), guest),
    remoteDriven: (guest) => remoteDrive.driven(guest),
    dialogOwner,
    leave,
    tabs: lists.closing(views.strip(sessionTabs), views.currentGuest),
    state,
    cdp,
    dispatchInput: tools.dispatchInput,
    urlPolicy,
    prompts,
    lists,
    assertUrl: urls.assertResolvedUrlAllowed,
    capture: (guest, geometryKey, pixels, signal) =>
      cdp.bounded(displayCapture(guest, geometryKey, pixels, signal), 2000, 'Browser display capture', signal),
    releaseCapture: displayCapture.release,
    captureTexture: (guest, documentId, pixels) =>
      options.base.displayTextures.acquire(guest, documentId, pixels.width, pixels.height),
    texturePainted: options.base.displayTextures.painted,
    ...browserPageGeometry(sharedTextureRendering),
  });
  const stopFollowingScale = followBrowserDisplayScale(screen, () => pageSurface.refreshScale(), options.onDiagnostic);
  const presentationReads = createBrowserPresentationReads({
    capture: (owner, signal, texture) => pageSurface.frame(owner, '', signal, texture),
    bounded: cdp.bounded,
  });
  views.onMoved((sessionId, guests, ended) => {
    lists.moved(guests);
    if (!ended) return;
    presentationReads.release(ended);
    pageSurface.release(ended);
    pageSurface.returned(sessionId, guests);
  });
  return { remoteDrive, tabs, remote, remoteTabs, pageSurface, lists, stopFollowingScale, presentationReads };
}
