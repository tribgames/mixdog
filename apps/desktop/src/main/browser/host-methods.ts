import { randomUUID } from 'node:crypto';

import { DESKTOP_IPC, MAIN_BROWSER_PAGE_PREFIX } from '../../shared/contract';
import { type Leases, userInputReason } from '../host/browser-engine/lease';
import type { createBrowserAgentBridge } from './agent-bridge';
import type { createBrowserGuestCdp } from './cdp';
import type { createBrowserCommandQueue } from './command-queue';
import type { createBrowserCookieJar } from './cookie-jar';
import type { createBrowserDisplayTracking } from './display-tracking';
import type { createBrowserDisplayTextures } from './display-textures';
import type { createBrowserGuestLifecycle } from './guest-lifecycle';
import type { BrowserGuestStateStore } from './host-state';
import { isPageInputControl, pageInputGuard } from './remote-input';
import { browserLocalInputOptions } from './host-policy';
import type { BrowserHost, BrowserHostFoundation } from './host-types';
import type { createBrowserHostPageIdentity } from './host-page-identity';
import type { createBrowserHostPresentation } from './host-presentation';
import type { createNativeFallback } from './native-fallback';
import type { createBrowserNativeViews } from './native-view';
import type { createPageFullscreen } from './page-fullscreen';
import type { createBrowserPartition } from './partition';
import type { createBrowserSessionStore } from './browser-session-store';
import { type BrowserSessionRegistry, browserSessionId } from './session-registry';
import { isSessionTabControl } from './tabs-close-result';
import type { createBrowserTaskLifecycle } from './task-lifecycle';
import type { BrowserWindow, WebContents } from 'electron';

type Presentation = ReturnType<typeof createBrowserHostPresentation>;
type Display = ReturnType<typeof createBrowserDisplayTracking>;
type NativeViews = ReturnType<typeof createBrowserNativeViews> | null;
type PageIdentity = ReturnType<typeof createBrowserHostPageIdentity>;
type CommandQueue = ReturnType<typeof createBrowserCommandQueue>;

export function createBrowserHostDisplayMethods(options: {
  sessions: BrowserSessionRegistry;
  /** Who shows a session's pages; a session shows its own when absent. */
  views?: Pick<BrowserHostFoundation['views'], 'isGone' | 'sessionOf' | 'currentGuest' | 'windowOf'>;
  displayTextures: ReturnType<typeof createBrowserDisplayTextures>;
  presentationReads: Presentation['presentationReads'];
  pageSurface: Presentation['pageSurface'];
  remoteDrive: Presentation['remoteDrive'];
  nativeViews: NativeViews;
  nativeFallback?: Pick<ReturnType<typeof createNativeFallback>, 'off' | 'engage' | 'shown'> | null;
  fullscreen: Pick<ReturnType<typeof createPageFullscreen>, 'reconcile' | 'leave'>;
  display: Display;
  pageIdentity: PageIdentity['store'];
  pagePreviews: PageIdentity['previews'];
}): Pick<
  BrowserHost,
  | 'browserPageFrame'
  | 'browserPageMetadata'
  | 'browserPresentNative'
  | 'browserLeaveFullscreen'
  | 'setGuestActive'
  | 'configureGuestViewport'
  | 'browserPageIdentity'
> & {
  /** The window of a part closes: it shows none of its pages any more. */
  partClosed(viewer: string): void;
} {
  const { sessions, nativeViews, nativeFallback, display } = options;
  const views = options.views ?? {
    isGone: () => false,
    sessionOf: (viewer: string) => viewer,
    currentGuest: (viewer: string) => sessions.currentGuest(viewer),
    windowOf: () => null,
  };
  /** The pages each viewer has mounted, with whether it draws their pixels. */
  const mounted = new Map<string, Map<WebContents, boolean>>();
  /** The page each viewer shows natively. */
  const native = new Map<string, WebContents>();
  /** Windows minimised or hidden: their pages go on counting themselves seen (the app's are never throttled). */
  const away = new WeakSet<BrowserWindow>();
  const watched = new WeakSet<BrowserWindow>();
  const isAway = (viewer: string): boolean => {
    const window = views.windowOf(viewer);
    if (!window || window.isDestroyed()) return false;
    if (!watched.has(window)) {
      watched.add(window);
      if (window.isMinimized() || !window.isVisible()) away.add(window);
      window.on('minimize', () => turn(window, true));
      window.on('hide', () => turn(window, true));
      window.on('restore', () => turn(window, !window.isVisible()));
      window.on('show', () => turn(window, window.isMinimized()));
    }
    return away.has(window);
  };
  const turn = (window: BrowserWindow, gone: boolean): void => {
    if (gone === away.has(window)) return;
    if (gone) away.add(window);
    else away.delete(window);
    for (const [viewer, pages] of mounted) {
      if (views.windowOf(viewer) !== window) continue;
      for (const guest of pages.keys()) if (!guest.isDestroyed()) refreshShown(guest);
    }
    if (nativeFallback?.off()) return;
    for (const [viewer, guest] of native) if (views.windowOf(viewer) === window) showNative(viewer, guest);
  };
  const showNative = (viewer: string, guest: WebContents | null): void => {
    if (guest && !guest.isDestroyed()) native.set(viewer, guest);
    else native.delete(viewer);
    display.setNativeShown(viewer, isAway(viewer) ? null : (native.get(viewer) ?? null));
  };
  /** Several windows may show the page: it runs, and paints, for as long as one of them does. */
  const refreshShown = (guest: WebContents): boolean => {
    const uses = [...mounted].flatMap(([viewer, pages]) => {
      const pixels = pages.get(guest);
      return pixels === undefined ? [] : pixels && !isAway(viewer);
    });
    const painted = uses.includes(true);
    options.displayTextures.setPanelActive(guest, painted);
    display.setPanelActive(guest, uses.length > 0, painted);
    return painted;
  };
  const mount = (viewer: string, guest: WebContents, pixels: boolean | null): boolean => {
    const pages = mounted.get(viewer) ?? new Map<WebContents, boolean>();
    for (const page of pages.keys()) if (page.isDestroyed()) pages.delete(page);
    if (pixels === null) pages.delete(guest);
    else pages.set(guest, pixels);
    if (pages.size) mounted.set(viewer, pages);
    else mounted.delete(viewer);
    return refreshShown(guest);
  };
  return {
    browserPageFrame(sessionId, previousFrameId = '', texture = false) {
      const owner = browserSessionId(sessionId);
      options.fullscreen.reconcile(owner);
      return options.presentationReads.read(owner, previousFrameId, texture);
    },
    async browserPageMetadata(sessionId) {
      options.fullscreen.reconcile(browserSessionId(sessionId));
      const facts = await options.pageSurface.metadata(browserSessionId(sessionId));
      return nativeFallback?.off() ? { ...facts, nativeOff: true } : facts;
    },
    browserPresentNative(sessionId, rect, placement) {
      const pictures = { enabled: false, shown: false };
      if (!nativeViews || nativeFallback?.off()) return pictures;
      const owner = browserSessionId(sessionId);
      if (views.isGone(owner)) return { enabled: true, shown: false };
      const guest = rect ? views.currentGuest(owner) : null;
      try {
        const { shown, focused } = nativeViews.present(owner, rect, placement);
        showNative(owner, shown ? guest : null);
        if (shown && guest) void nativeFallback?.shown(guest);
        return { enabled: true, shown, focused };
      } catch (error) {
        if (!nativeFallback) throw error;
        void nativeFallback.engage('place', error);
        return pictures;
      }
    },
    browserLeaveFullscreen(sessionId) {
      options.fullscreen.leave(browserSessionId(sessionId));
    },
    setGuestActive(sessionId, webContentsId, active, pixels = active) {
      const owner = browserSessionId(sessionId);
      // Its pages went back as its window closed (partClosed).
      if (views.isGone(owner)) return;
      const session = views.sessionOf(owner);
      let guest = sessions.guestForSession(session, webContentsId);
      if (!guest) {
        sessions.bindVisibleGuest(session, webContentsId, active);
        guest = sessions.guestForSession(session, webContentsId);
      }
      if (!guest) return;
      const hasPixels = active && pixels;
      // Restore a shown page before repainting it; a hidden one throttles.
      const painted = mount(owner, guest, active ? hasPixels : null);
      if (!hasPixels) {
        // Only local display reads; an old tab's final report must not
        // cancel a read already serving the newly selected page.
        if (guest === views.currentGuest(owner)) options.presentationReads.release(owner);
        if (!painted) options.pageSurface.releasePixels(owner, guest);
      }
      // A late display report must never undo a newer tab selection.
      if (hasPixels && guest === views.currentGuest(owner)) guest.invalidate();
    },
    partClosed(viewer) {
      const pages = mounted.get(viewer);
      mounted.delete(viewer);
      for (const guest of pages?.keys() ?? []) if (!guest.isDestroyed()) refreshShown(guest);
      showNative(viewer, null);
    },
    async configureGuestViewport(sessionId, webContentsId, config) {
      const owner = browserSessionId(sessionId);
      const guest = sessions.guestForSession(views.sessionOf(owner), webContentsId);
      if (!guest || guest.id !== webContentsId) {
        throw new Error('Browser guest is unavailable.');
      }
      await options.remoteDrive.configurePane(guest, config);
    },
    browserPageIdentity(url, preview = false) {
      const identity = options.pageIdentity.lookup(url);
      if (preview && !identity?.thumbnail) options.pagePreviews.request(url);
      return identity;
    },
  };
}

export function createBrowserRemoteHostMethods(options: {
  remote: Presentation['remote'];
  remoteTabs: Presentation['remoteTabs'];
  display: Display;
  sessions: BrowserSessionRegistry;
  state: BrowserGuestStateStore;
  /** Who shows the page (part-views). */
  viewerOf?: (guest: WebContents) => string | undefined;
  queue: Pick<CommandQueue, 'executeSerialized' | 'executeLocal' | 'interruptForLocal'>;
  /** Present when the core drives the browser through the engine lane: paired-client
   *  input shares the same page lease takeover as local PC input. */
  engine?: { isEngineMode(): boolean; leases: Leases };
  /** The finished host, whose own methods these delegate to. */
  host: () => BrowserHost;
}): Pick<
  BrowserHost,
  'remoteBrowserStream' | 'remoteBrowserControl' | 'remoteTabs' | 'remoteTabsWatch' | 'remoteTabOpen'
> {
  const { remote, remoteTabs } = options;
  /** Takes a paired client's control the way its type goes. */
  const carryOut: BrowserHost['remoteBrowserControl'] = (owner, control) => {
    // Sizing the view is presentation, like the pane's own resize: it neither
    // waits behind nor interrupts an agent command. Tab chrome is the same,
    // as the local pane's tab controls are.
    if (control.type === 'viewport' || isSessionTabControl(control)) {
      return remote.remoteBrowserControl(owner, control);
    }
    // A dialog answer takes the pane's own path: bound to the shown
    // document and prompt, and never queued behind the command it blocks.
    const guest = options.sessions.currentGuest(owner);
    if (control.type === 'answer-dialog') {
      return options.host().browserPageControl((guest && options.viewerOf?.(guest)) ?? owner, control);
    }
    if (!guest || guest.isDestroyed()) {
      return options.queue.executeSerialized({ action: 'remote_control', session_id: owner }, undefined, (signal) =>
        remote.remoteBrowserControl(owner, control, signal)
      );
    }
    const engine = options.engine?.isEngineMode() ? options.engine.leases : undefined;
    const pageId = options.state.pageId(guest);
    const command = { action: 'remote_control', session_id: owner, tab: pageId };
    if (control.type === 'reload' || control.type === 'stop') {
      if (engine) engine.onUserInput(pageId, userInputReason(control));
      else options.queue.interruptForLocal(command);
      return remote.remoteBrowserControl(owner, control);
    }
    if (isPageInputControl(control)) {
      // Input for a document the page already left must not take the page
      // from the agent working on the new one.
      try {
        pageInputGuard(options.state, options.sessions, owner, guest, control.documentId)();
      } catch (error) {
        return Promise.reject(error);
      }
    }
    if (engine) {
      return engine.executeLocal(pageId, (signal) => remote.remoteBrowserControl(owner, control, signal), {
        ...browserLocalInputOptions(control),
        reason: userInputReason(control),
      });
    }
    return options.queue.executeLocal(
      command,
      (signal) => remote.remoteBrowserControl(owner, control, signal),
      browserLocalInputOptions(control)
    );
  };
  return {
    remoteBrowserStream(sessionId, streamOptions) {
      const owner = browserSessionId(sessionId);
      options.display.setRemoteViewing(owner, Boolean(streamOptions));
      return remote.remoteBrowserStream(owner, streamOptions);
    },
    remoteBrowserControl(sessionId, control) {
      const owner = browserSessionId(sessionId);
      if (control.type === 'viewport') return carryOut(owner, control);
      remote.viewerActed(owner);
      // Once more when it was carried out: it may have waited behind an agent command.
      return carryOut(owner, control).finally(() => remote.viewerActed(owner));
    },
    remoteTabs: () => remoteTabs.list(),
    remoteTabsWatch: (on) => remoteTabs.watch(on),
    async remoteTabOpen(url) {
      const id = `${MAIN_BROWSER_PAGE_PREFIX}${randomUUID().replaceAll('-', '')}`;
      await options.host().remoteBrowserControl(id, { type: 'navigate', url });
      remoteTabs.changed();
      return remoteTabs.list().find((tab) => tab.id === id) ?? { id, title: '', url, loading: true };
    },
  };
}

export function createBrowserSessionRelease(options: {
  display: Display;
  remote: Presentation['remote'];
  presentationReads: Presentation['presentationReads'];
  nativeViews: NativeViews;
  releaseLocal: CommandQueue['releaseLocal'];
  pageSurface: Presentation['pageSurface'];
  lifecycle: ReturnType<typeof createBrowserGuestLifecycle>;
  taskLifecycle: ReturnType<typeof createBrowserTaskLifecycle<WebContents>>;
  downloadLedger: ReturnType<typeof createBrowserPartition>['downloadLedger'];
  sendToRenderer: (channel: string, ...args: unknown[]) => void;
  remoteTabs: Presentation['remoteTabs'];
}): BrowserHost['releaseSession'] {
  return (sessionId: string, releaseOptions: { restore?: boolean } = {}): void => {
    const ownerSessionId = browserSessionId(sessionId);
    const unloaded = releaseOptions.restore === true;
    options.display.release(ownerSessionId);
    options.remote.releaseViewer(ownerSessionId);
    if (!unloaded) options.remote.forgetGeometry(ownerSessionId);
    options.presentationReads.release(ownerSessionId);
    options.nativeViews?.present(ownerSessionId, null);
    options.releaseLocal({ action: 'remote_control', session_id: ownerSessionId });
    options.pageSurface.release(ownerSessionId);
    options.lifecycle.releaseSession(ownerSessionId, unloaded);
    options.taskLifecycle.forget(ownerSessionId, { keepTurn: unloaded });
    // An unloaded session's finished downloads are still listed for the user.
    // A closed main tab's downloads go on, as in any browser; a deleted conversation's do not.
    if (!unloaded) {
      options.downloadLedger.release(ownerSessionId, {
        cancel: !ownerSessionId.startsWith(MAIN_BROWSER_PAGE_PREFIX),
      });
    }
    options.sendToRenderer(DESKTOP_IPC.browserSessionReleased, ownerSessionId, unloaded ? 'unloaded' : 'gone');
    options.remoteTabs.changed();
  };
}

/** The bridge toggle and teardown share one disposed flag. */
export function createBrowserHostLifecycleMethods(options: {
  bridge: ReturnType<typeof createBrowserAgentBridge>;
  remoteTabs: Presentation['remoteTabs'];
  userReclaimTimer: NodeJS.Timeout;
  stopFollowingScale: () => void;
  lists: { dispose(): void };
  stopPageDrags: () => void;
  presentationReads: Presentation['presentationReads'];
  stopSessionAutosave: () => void;
  sessionStore: ReturnType<typeof createBrowserSessionStore>;
  pagePreviews: PageIdentity['previews'];
  pageIdentityFile: PageIdentity['file'];
  cookieJar: ReturnType<typeof createBrowserCookieJar>;
  partition: ReturnType<typeof createBrowserPartition>;
  visibleGuests: () => WebContents[];
  detach: ReturnType<typeof createBrowserGuestCdp>['detach'];
  lifecycle: ReturnType<typeof createBrowserGuestLifecycle>;
}): Pick<BrowserHost, 'setBridgeEnabled' | 'dispose'> {
  const { bridge } = options;
  let disposed = false;
  let bridgeWanted = false;
  return {
    setBridgeEnabled(enabled: boolean): void {
      if (disposed || bridgeWanted === enabled) return;
      bridgeWanted = enabled;
      if (enabled) bridge.start();
      // A failed stop leaves nothing to undo here; a later enable starts afresh.
      else void bridge.stop().catch(() => undefined);
    },
    async dispose(): Promise<void> {
      if (disposed) return;
      disposed = true;
      options.remoteTabs.dispose();
      clearInterval(options.userReclaimTimer);
      options.stopFollowingScale();
      options.lists.dispose();
      options.stopPageDrags();
      options.presentationReads.dispose();
      options.stopSessionAutosave();
      // Teardown goes on past a failed final save or flush.
      await options.sessionStore.save().catch(() => undefined);
      await options.pageIdentityFile.flush().catch(() => undefined);
      options.pagePreviews.dispose();
      await options.cookieJar.dispose();
      options.partition.dispose();
      for (const guest of options.visibleGuests()) {
        await options.detach(guest);
      }
      await bridge.stop();
      options.lifecycle.destroyAllPrimaryPages();
    },
  };
}
