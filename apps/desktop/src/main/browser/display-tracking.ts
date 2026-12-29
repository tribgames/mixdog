import type { WebContents } from 'electron';
import { createBrowserPagePower, type PageActivity } from './page-power';
import type { BrowserSessionRegistry } from './session-registry';

type DisplaySessions = Pick<
  BrowserSessionRegistry,
  'sessionIdForGuest' | 'currentGuest' | 'visibleGuests' | 'backgroundPages'
>;

export function createBrowserDisplayTracking(
  sessions: DisplaySessions,
  setActivity?: (guest: WebContents, activity: PageActivity) => void
) {
  const panelActiveGuests = new Set<WebContents>();
  const panelPixelGuests = new Set<WebContents>();
  const nativeShownGuests = new Map<string, WebContents>();
  const remoteViewingSessions = new Set<string>();
  const isNativeShown = (guest: WebContents) => [...nativeShownGuests.values()].includes(guest);
  const isRemoteShown = (guest: WebContents) => {
    const owner = sessions.sessionIdForGuest(guest);
    return owner !== undefined && remoteViewingSessions.has(owner) && sessions.currentGuest(owner) === guest;
  };
  const shownBy = (guest: WebContents): 'panel' | 'native' | 'remote' | null => {
    if (panelActiveGuests.has(guest)) return 'panel';
    if (isNativeShown(guest)) return 'native';
    return isRemoteShown(guest) ? 'remote' : null;
  };
  const isPainted = (guest: WebContents) => panelPixelGuests.has(guest) || isNativeShown(guest) || isRemoteShown(guest);
  /** A pane the user can see draws the page: mounted, in front and its window visible. */
  const isOnScreen = (guest: WebContents) => panelPixelGuests.has(guest);
  const power = createBrowserPagePower<WebContents>({
    isDisplayed: (guest) => shownBy(guest) !== null,
    isPainted,
    isOnScreen,
    setActivity,
  });
  const refreshSession = (sessionId: string) => {
    for (const guest of sessions.visibleGuests(sessionId)) power.refresh(guest);
    for (const page of sessions.backgroundPages(sessionId).values()) power.refresh(page.guest);
  };
  /** On this PC's screen: a mounted panel or a native view shows it (a
   *  phone streaming the page is not the desktop panel). */
  const isShown = (guest: WebContents) => {
    const by = shownBy(guest);
    return by === 'panel' || by === 'native';
  };
  const shownWaiters = new Set<() => void>();
  const shownChanged = () => {
    for (const waiter of [...shownWaiters]) waiter();
  };

  return {
    power,
    /** A new page: power tracks it, and its panel report dies with it. */
    track(guest: WebContents): void {
      power.track(guest);
      guest.once('destroyed', () => {
        panelActiveGuests.delete(guest);
        panelPixelGuests.delete(guest);
      });
    },
    /** A panel mounted or unmounted this page; `pixels` tracks whether any pane
     *  consumes its frames. */
    setPanelActive(guest: WebContents, active: boolean, pixels = active): void {
      if (active) panelActiveGuests.add(guest);
      else panelActiveGuests.delete(guest);
      if (active && pixels) panelPixelGuests.add(guest);
      else panelPixelGuests.delete(guest);
      power.refresh(guest);
      shownChanged();
    },
    /** `viewer`: the session's panel, or a part of it in a window of its own (part-views). */
    setNativeShown(viewer: string, guest: WebContents | null): void {
      const previous = nativeShownGuests.get(viewer);
      if (guest) nativeShownGuests.set(viewer, guest);
      else nativeShownGuests.delete(viewer);
      if (previous && previous !== guest) power.refresh(previous);
      if (guest) power.refresh(guest);
      shownChanged();
    },
    isShown,
    isOnScreen,
    /** Calls `listener` after each change of what panels and native views show. */
    onShownChanged: (listener: () => void): void => void shownWaiters.add(listener),
    /** What currently counts the page as displayed, for diagnostics; null when nothing does. */
    shownBy,

    /** Resolves true once a panel or native view shows `guest`, false at
     *  `timeoutMs` (or when `signal` aborts) if none did. */
    waitUntilShown(guest: WebContents, timeoutMs: number, signal?: AbortSignal): Promise<boolean> {
      if (isShown(guest)) return Promise.resolve(true);
      // An abort that already happened fires no event for a later listener.
      if (signal?.aborted) return Promise.resolve(false);
      return new Promise((resolve) => {
        const finish = (shown: boolean) => {
          clearTimeout(timer);
          shownWaiters.delete(check);
          signal?.removeEventListener('abort', abort);
          resolve(shown);
        };
        const check = () => {
          if (isShown(guest)) finish(true);
        };
        const abort = () => finish(false);
        const timer = setTimeout(() => finish(false), timeoutMs);
        shownWaiters.add(check);
        signal?.addEventListener('abort', abort, { once: true });
      });
    },
    setRemoteViewing(sessionId: string, viewing: boolean): void {
      if (viewing) remoteViewingSessions.add(sessionId);
      else remoteViewingSessions.delete(sessionId);
      refreshSession(sessionId);
    },
    isRemoteViewing: (sessionId: string) => remoteViewingSessions.has(sessionId),
    /** Forget a released session's native and remote displays. */
    release(sessionId: string): void {
      nativeShownGuests.delete(sessionId);
      remoteViewingSessions.delete(sessionId);
    },
  };
}
