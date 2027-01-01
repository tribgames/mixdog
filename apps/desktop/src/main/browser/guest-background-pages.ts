import type { BaseWindow, WebContents } from 'electron';

import { createBackgroundReclaimer } from './background-reclaim';
import type { GuestAttach } from './guest-initialize';
import { type BrowserGuestStateStore, pushBounded } from './host-state';
import { type BrowserSessionRegistry, DEFAULT_BROWSER_SESSION_ID } from './session-registry';
import { normalizeBackgroundTabName } from './tab-policy';
import type { BackgroundPage } from './tabs-contract';

interface BrowserBackgroundPagesHost {
  sessions: BrowserSessionRegistry;
  state: BrowserGuestStateStore;
  /** A background page mid-command must not be reclaimed as idle. */
  isBackgroundBusy(sessionId: string, name: string): boolean;
  isShown?(guest: WebContents): boolean;
  lastActiveAt?(guest: WebContents, now: number): number;
  /** Runs before the popup's debugger attaches (e.g. inherit agent drive). */
  beforePopupInit?(opener: WebContents, popup: WebContents, selected: boolean): void;
  /** `selected`: a person's gesture opened it, and it is now their selected tab. */
  onPopup?(opener: WebContents, popup: WebContents, selected: boolean): void;
}

/** Background pages are addressed by page id; only a live window can answer. */
function backgroundEntryForPageId(
  sessions: BrowserSessionRegistry,
  state: BrowserGuestStateStore,
  sessionId: string,
  pageId: string
): [string, BackgroundPage] | null {
  for (const entry of sessions.backgroundPages(sessionId)) {
    if (!entry[1].window.isDestroyed() && state.pageId(entry[1].guest).toLowerCase() === pageId.toLowerCase()) {
      return entry;
    }
  }
  return null;
}

/** Destroy one background page's window and forget its registry entry. */
function closeBackgroundPage(
  sessions: BrowserSessionRegistry,
  state: BrowserGuestStateStore,
  sessionId: string,
  name: string,
  entry: BackgroundPage
): void {
  if (!entry.window.isDestroyed()) {
    try {
      entry.window.destroy();
    } catch {
      /* teardown already won */
    }
  }
  sessions.deleteBackgroundPage(sessionId, name, entry);
  state.changed(entry.guest, 'background');
}

function closeAllBackgroundPages(sessions: BrowserSessionRegistry, state: BrowserGuestStateStore): void {
  for (const [sessionId, name, page] of sessions.allBackgroundEntries()) {
    closeBackgroundPage(sessions, state, sessionId, name, page);
  }
  sessions.clearBackgroundPages();
}

/** The session's next popup name, never colliding with a page it still holds. */
function nextPopupTabName(sessions: BrowserSessionRegistry, counters: Map<string, number>, sessionId: string): string {
  let nextPopupId = counters.get(sessionId) ?? 0;
  let name = '';
  do {
    name = `popup-${++nextPopupId}`;
  } while (sessions.backgroundPages(sessionId).has(name));
  counters.set(sessionId, nextPopupId);
  return name;
}

/** `create`: a new page and its window. `initialize`: wires a new page as
 *  every guest is wired, its debugger coming up as `attach` says. */
export function createBrowserBackgroundPages(
  host: BrowserBackgroundPagesHost,
  pages: {
    create(): { window: BaseWindow; guest: WebContents };
    initialize(guest: WebContents, attach: GuestAttach): void;
  }
) {
  const { sessions, state } = host;
  const nextPopupIdsBySession = new Map<string, number>();
  const reclaimer = createBackgroundReclaimer({
    sessions,
    isBackgroundBusy: host.isBackgroundBusy,
    isShown: host.isShown,
    lastActiveAt: host.lastActiveAt,
    holdsUnfinishedWork: (sessionId, guest) => state.holdsUnfinishedWork(guest, sessions.turnLive(sessionId)),
    close: (sessionId, name, entry) => closeBackgroundPage(sessions, state, sessionId, name, entry),
  });

  function trackBackgroundPage(
    sessionId: string,
    name: string,
    page: { window: BaseWindow; guest: WebContents },
    kind: BackgroundPage['kind'],
    opener?: WebContents,
    attach: GuestAttach = kind === 'popup' ? 'opened' : 'now'
  ): BackgroundPage {
    const win = page.window;
    let pageKind = kind;
    const entry: BackgroundPage = {
      window: win,
      guest: page.guest,
      lastUsedAt: Date.now(),
      // A page's `background` fact follows its kind (a person's own tab is
      // not one), so every change of it is a change of the page's facts.
      get kind() {
        return pageKind;
      },
      set kind(next) {
        if (next === pageKind) return;
        pageKind = next;
        state.changed(page.guest, 'background');
      },
      ...(opener ? { openerPageId: state.pageId(opener), opener } : {}),
    };
    sessions.setBackgroundPage(sessionId, name, entry);
    pages.initialize(entry.guest, attach);
    state.changed(entry.guest, 'background');
    win.once('closed', () => {
      sessions.deleteBackgroundPage(sessionId, name, entry);
      state.changed(entry.guest, 'background');
    });
    return entry;
  }

  /** Track a popup as its opener session's page, unless capacity is gone.
   *  `select`: a person's gesture opened it in front (popup-focus), so it
   *  becomes the selected tab as their own pick would; an agent's stays
   *  behind and is reported to the agent. */
  function adoptPopup(opener: WebContents, popup: { window: BaseWindow; guest: WebContents }, select: boolean): void {
    if (popup.window.isDestroyed()) return;
    const ownerSessionId = sessions.sessionIdForGuest(opener) ?? DEFAULT_BROWSER_SESSION_ID;
    try {
      reclaimer.admit(ownerSessionId);
    } catch (error) {
      pushBounded(state.for(opener).networkFailures, `Blocked popup creation: ${(error as Error).message}`);
      try {
        popup.window.destroy();
      } catch {
        /* creation already failed */
      }
      return;
    }
    const popupName = nextPopupTabName(sessions, nextPopupIdsBySession, ownerSessionId);
    // A navigation forgets the opener's actor, so an agent page nobody claimed still counts as the agent's.
    const actor = state.peek(opener)?.actor;
    const parent = sessions.backgroundPageForGuest(ownerSessionId, opener);
    const byAgent =
      !select &&
      (actor === 'agent' ||
        (actor === undefined && !parent?.keepAlive && (parent?.kind === 'agent' || parent?.byAgent === true)));
    host.beforePopupInit?.(opener, popup.guest, select);
    trackBackgroundPage(ownerSessionId, popupName, popup, 'popup', opener).byAgent = byAgent;
    pushBounded(state.for(opener).openedPopups, popupName);
    // The facts of the opener list the popup: an engine lane publishes them when this fires.
    state.changed(opener, 'popup');
    host.onPopup?.(opener, popup.guest, select);
    if (select) {
      sessions.selectGuest(ownerSessionId, popup.guest);
      // Like a tab the person picked: panes stop following the agent's page.
      sessions.pauseAgentFollow(ownerSessionId);
    }
  }

  function ensureOffscreen(sessionId: string, rawName = ''): BackgroundPage {
    const name = normalizeBackgroundTabName(rawName);
    const existing = sessions.backgroundPages(sessionId).get(name);
    if (existing && !existing.window.isDestroyed()) {
      existing.lastUsedAt = Date.now();
      return existing;
    }
    reclaimer.admit(sessionId);
    // Never shown: the page runs fully (navigate/click/snapshot are JS, not
    // frames). Screenshots go through CDP Page.captureScreenshot, which renders
    // server-side in the Blink compositor and does not need an on-screen
    // surface — an invalidate() before capture forces the frame.
    return trackBackgroundPage(sessionId, name, pages.create(), 'agent');
  }

  /** Recreate a page that went away, under the tab id it had: a saved page of
   *  an unloaded session, or a handed-over tab the user closed. Its debugger
   *  waits for the restored page's first document. */
  function restorePage(sessionId: string, name: string, kind: BackgroundPage['kind'], pageId?: string): BackgroundPage {
    const page = pages.create();
    // Before the page is tracked, so nothing is ever published under another id.
    if (pageId) state.adoptPage(page.guest, pageId);
    return trackBackgroundPage(sessionId, name, page, kind, undefined, 'restored');
  }

  /** Close every background page of one session. */
  function closeSession(sessionId: string): void {
    for (const [name, entry] of [...sessions.backgroundPages(sessionId)]) {
      closeBackgroundPage(sessions, state, sessionId, name, entry);
    }
  }

  return {
    admit: (sessionId: string, adding?: number) => reclaimer.admit(sessionId, adding),
    sweep: (now?: number) => reclaimer.sweep(now),
    adoptPopup,
    ensureOffscreen,
    restorePage,
    entryByPageId: (sessionId: string, pageId: string) => backgroundEntryForPageId(sessions, state, sessionId, pageId),
    close: (sessionId: string, name: string, entry: BackgroundPage) =>
      closeBackgroundPage(sessions, state, sessionId, name, entry),
    closeSession,
    closeAll: () => closeAllBackgroundPages(sessions, state),
    /** A released session numbers its next popups from the start. */
    forgetPopupNames: (sessionId: string) => nextPopupIdsBySession.delete(sessionId),
  };
}
