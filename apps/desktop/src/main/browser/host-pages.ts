import { type BrowserWindow, ipcMain, type WebContents } from 'electron';

import { DESKTOP_IPC } from '../../shared/contract';
import type { UserInputReason } from '../host/browser-engine/lease';
import type { BrowserCommand } from './host-types';
import type { createBrowserDisplayTextures } from './display-textures';
import type { createBrowserDisplayTracking } from './display-tracking';
import { createBrowserGuestLifecycle } from './guest-lifecycle';
import type { BrowserGuestStateStore } from './host-state';
import type { BrowserHostFoundation } from './host-types';
import type { createBrowserHostPageIdentity } from './host-page-identity';
import type { createBrowserLeaveConfirmation } from './leave-confirmation';
import { createBrowserNativeViews } from './native-view';
import { watchBrowserPageDrags } from './page-drags';
import { createPageFullscreen } from './page-fullscreen';
import { browserPageDrawn } from './page-hosts';
import { watchPageKeys } from './page-keys';
import { browserPageWindow } from './page-window';
import { type BrowserSessionRegistry, DEFAULT_BROWSER_SESSION_ID } from './session-registry';
import { createBrowserTaskLifecycle } from './task-lifecycle';
import { createUserTakesPage } from './user-takes-page';

/** What every new guest is wired to as it appears. */
function watchBrowserGuest(
  guest: WebContents,
  watchers: {
    display: ReturnType<typeof createBrowserDisplayTracking>;
    displayTextures: ReturnType<typeof createBrowserDisplayTextures>;
    nativeViews: ReturnType<typeof createBrowserNativeViews> | null;
    views: BrowserHostFoundation['views'];
    fullscreen: ReturnType<typeof createPageFullscreen>;
    leave: ReturnType<typeof createBrowserLeaveConfirmation>;
    pageIdentity: ReturnType<typeof createBrowserHostPageIdentity>;
    linkedSignIns: BrowserHostFoundation['linkedSignIns'];
  }
): void {
  const { leave } = watchers;
  watchers.display.track(guest);
  watchers.views.watch(guest);
  // "Continue with Google/GitHub" sign-ins this page completes are remembered.
  watchers.linkedSignIns.watch(guest);
  watchers.displayTextures.attach(guest);
  watchers.nativeViews?.watch(guest);
  watchers.fullscreen.watch(guest);
  // Without a listener Electron keeps the page silently; a person's
  // request is asked about instead (see leave-confirmation).
  guest.on('will-prevent-unload', (event) => leave.vetoed(guest, () => event.preventDefault()));
  guest.on('did-start-navigation', (details) => {
    if (details.isMainFrame) leave.settled(guest, details.isSameDocument);
  });
  watchers.pageIdentity.track(guest);
}

function createBrowserHostTaskLifecycle(sessions: BrowserSessionRegistry, state: BrowserGuestStateStore) {
  return createBrowserTaskLifecycle<WebContents>({
    close: (guest) => browserPageWindow(guest)?.destroy(),
    canClose: (guest) => !state.for(guest).pendingDialog,
    turnFinished: (sessionId, turnId) => sessions.finishTurn(sessionId, turnId),
    turnForgotten: (sessionId) => sessions.forgetTurn(sessionId),
    preserve: (guest) => {
      const owner = sessions.sessionIdForGuest(guest);
      const page = owner ? sessions.backgroundPageForGuest(owner, guest) : undefined;
      if (page) page.keepAlive = true;
    },
  });
}

export function createBrowserHostPages(options: {
  window: BrowserWindow;
  base: Pick<
    BrowserHostFoundation,
    | 'partition'
    | 'ensurePartitionReady'
    | 'state'
    | 'sessions'
    | 'views'
    | 'cdp'
    | 'urlPolicy'
    | 'isBackgroundBusy'
    | 'isForegroundBusy'
    | 'settle'
    | 'display'
    | 'displayTextures'
    | 'leave'
    | 'pageIdentity'
    | 'nativeView'
    | 'sendToWindow'
    | 'linkedSignIns'
  >;
  onGuest?: (guest: WebContents) => void;
  /** Cancel the agent on a page a person took over natively; `pointer` true: a press that holds the page until
   *  its release (false). */
  interruptForLocal: (command: BrowserCommand, reason: UserInputReason, pointer?: boolean) => void;
}) {
  const { window, base } = options;
  const { state, sessions, views } = base;
  const lifecycle = createBrowserGuestLifecycle({
    window,
    partitionSession: () => base.partition.session,
    ensurePartitionReady: base.ensurePartitionReady,
    state,
    sessions,
    cdp: base.cdp,
    urlPolicy: base.urlPolicy,
    isBackgroundBusy: base.isBackgroundBusy,
    isShown: (guest) => base.display.isShown(guest),
    power: base.display.power,
    apart: views.apart,
    home: views.home,
    wholeWindow: views.wholeWindow,
    // A page with a queued or running command, or a download of its session,
    // is still in use: a stand-in is not tidied away under it.
    isPageBusy: (sessionId) =>
      base.isForegroundBusy(sessionId) || base.partition.downloadLedger.hasActiveDownload(sessionId),
    waitForLoadSettle: base.settle.waitForLoadSettle,
    waitUntilShown: (guest, timeoutMs, signal) => base.display.waitUntilShown(guest, timeoutMs, signal),
    // A popup the person brought up is theirs: no agent turn closes it.
    onPopup: (opener, popup, selected) => {
      views.join(opener, popup);
      taskLifecycle.inherit(opener, popup);
      if (selected) retainGuest(popup);
    },
    onGuest: (guest) => {
      watchBrowserGuest(guest, {
        display: base.display,
        displayTextures: base.displayTextures,
        nativeViews,
        views,
        fullscreen,
        leave: base.leave,
        pageIdentity: base.pageIdentity,
        linkedSignIns: base.linkedSignIns,
      });
      if (nativeViews)
        watchPageKeys(guest, {
          appKeys: () => views.hasAppKeys(guest),
          focusWindow: () => views.windowOfGuest(guest).webContents.focus(),
          tell: (key) => base.sendToWindow(views.windowOfGuest(guest), DESKTOP_IPC.browserPageKey, key),
        });
      options.onGuest?.(guest);
    },
    nativeView: base.nativeView,
  });
  const nativeViews = base.nativeView
    ? createBrowserNativeViews({
        shell: window,
        shellOf: views.windowOf,
        currentGuest: views.currentGuest,
        has: views.has,
        // It is counted as shown only after this: it draws from now on, or there would be nothing to wait for.
        drawn: (guest) => {
          const release = base.display.power.picture(guest);
          const drawn = browserPageDrawn(guest);
          if (drawn) void drawn.finally(release);
          else release();
          return drawn;
        },
        // Native input bypasses browserPageControl, so it takes over from the
        // agent here, exactly as a relayed local gesture would. The page
        // already has the input, so nothing waits on the passkey prompt's return.
        humanInput: (guest, typing, pointer, acts) => {
          if (guest.isDestroyed()) return;
          const owner = sessions.sessionIdForGuest(guest) ?? DEFAULT_BROWSER_SESSION_ID;
          const pageId = state.pageId(guest);
          if (acts) {
            state.personActed(guest);
            base.display.power.personActs(guest);
          }
          if (pointer === false) {
            options.interruptForLocal({ action: 'remote_control', session_id: owner, tab: pageId }, 'pointer', false);
            return;
          }
          userTakesPage(guest);
          options.interruptForLocal(
            { action: 'remote_control', session_id: owner, tab: pageId },
            typing ? 'key' : 'pointer',
            pointer
          );
          state.for(guest).userInput = true;
          if (typing) state.for(guest).userEdits = true;
          state.for(guest).actor = 'person';
          state.for(guest).personDialogAnswerAt = undefined;
          return base.cdp.stopDriving(guest);
        },
      })
    : null;
  const fullscreen = createPageFullscreen({
    shellOf: views.windowOfGuest,
    viewerOf: views.viewerOf,
    currentGuest: views.currentGuest,
    isShown: (guest) => base.display.isShown(guest),
    // Another window of the session shows another page: it is not told.
    changed: (viewer, active, shell) => {
      if (!views.isGone(viewer)) {
        base.sendToWindow(shell, DESKTOP_IPC.browserFullscreenChanged, {
          sessionId: views.sessionOf(viewer),
          active,
        });
      }
    },
  });
  views.onMoved((_sessionId, guests, ended) => {
    fullscreen.moved(guests);
    // Its window goes with every view still in it.
    if (ended) nativeViews?.present(ended, null);
    nativeViews?.moved();
  });
  // A page's picture gets no drag of the system's.
  const stopPageDrags = nativeViews
    ? watchBrowserPageDrags({
        ipc: ipcMain,
        partition: () => base.partition.session,
        tell: (guest, drag) => base.sendToWindow(views.windowOfGuest(guest), DESKTOP_IPC.browserPageDrag, drag),
      })
    : () => {};
  const taskLifecycle = createBrowserHostTaskLifecycle(sessions, state);
  const retainGuest = taskLifecycle.retain;
  const userTakesPage = createUserTakesPage({
    sessionIdForGuest: (guest) => sessions.sessionIdForGuest(guest),
    claimPage: lifecycle.claimPage,
    retain: retainGuest,
  });
  return { lifecycle, nativeViews, fullscreen, taskLifecycle, retainGuest, stopPageDrags };
}
