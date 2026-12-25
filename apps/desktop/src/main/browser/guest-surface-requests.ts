import type { BrowserWindow, WebContents } from 'electron';

import { DESKTOP_IPC, type DesktopBrowserOpenRequest } from '../../shared/contract';
import type { BrowserSurfaceChange } from '../host/browser-surface-report';
import type { BrowserGuestStateStore } from './host-state';
import { type BrowserOpenDetail, browserOpenRequest, revealBrowserPage } from './page-reveal';
import type { BrowserSessionRegistry } from './session-registry';

/** How long an `open` waits for a panel to show its page before it reports
 *  the reveal as pending: a first open loads the pane and attaches the page. */
const REVEAL_SETTLE_MS = 3_000;

interface BrowserSurfaceRequestsHost {
  window: BrowserWindow;
  sessions: BrowserSessionRegistry;
  state: BrowserGuestStateStore;
  /** The window of its own the page `tabId`, else the session's selected one, stands in. */
  apart?(sessionId: string, tabId?: string): { whole: boolean; raise(): void } | null;
  /** The conversation's own window, whose panel is asked instead of the main one's, once its page is up. */
  home?(sessionId: string): { window: BrowserWindow; raise(): void; whenUp(tell: () => void): void } | null;
  /** The window that shows the session's whole panel and nothing else. */
  wholeWindow?(sessionId: string): BrowserWindow | null;
  /** True once a panel (or native view) on this PC shows the page; false
   *  when none does within `timeoutMs` (display-tracking). */
  waitUntilShown?(guest: WebContents, timeoutMs: number, signal?: AbortSignal): Promise<boolean>;
}

export function createBrowserSurfaceRequests(host: BrowserSurfaceRequestsHost) {
  const { window, sessions, state } = host;
  const surfaceListeners = new Set<(change: BrowserSurfaceChange) => void>();

  /** `handoff`: a takeover needs the user on the page, so the panel opens even
   *  where they closed it. `detail`: what an agent's `open` showed, or why it
   *  failed (browserOpenRequest). */
  function requestBrowserSurface(
    sessionId: string,
    reveal: boolean | 'hide' | 'handoff',
    detail?: BrowserOpenDetail
  ): void {
    if (window.isDestroyed() || window.webContents.isDestroyed()) {
      throw new Error('desktop window is unavailable');
    }
    const request: DesktopBrowserOpenRequest = browserOpenRequest(sessionId, reveal, detail);
    const apart = request.hide || request.error ? null : host.apart?.(sessionId, request.tabId);
    const home = host.home?.(sessionId) ?? null;
    if (request.handoff) (apart ?? home)?.raise();
    const tell = (target: BrowserWindow, told: DesktopBrowserOpenRequest) => {
      if (!target.isDestroyed() && !target.webContents.isDestroyed())
        target.webContents.send(DESKTOP_IPC.browserOpenRequested, told);
    };
    // The page is seen in its own window: the panel, with other tabs, does not open for it.
    const panel = () =>
      tell(host.home?.(sessionId)?.window ?? window, apart && !apart.whole ? { sessionId, reveal: false } : request);
    if (home) home.whenUp(panel);
    else panel();
    const whole = request.hide ? host.wholeWindow?.(sessionId) : null;
    if (whole) tell(whole, request);
    // A failed open reveals nothing, so the core is not told.
    if (request.hide || (request.reveal === true && !request.error)) {
      for (const listener of surfaceListeners) listener({ sessionId, tabId: request.tabId, surface: request });
    }
  }

  /** Reveals and hides as `host/browser/surface` (registerBrowserSurfaceReport's source). */
  function onSurfaceChanged(listener: (change: BrowserSurfaceChange) => void): () => void {
    surfaceListeners.add(listener);
    return () => surfaceListeners.delete(listener);
  }

  /** `open`: `shown` once a panel on screen displays the page; `pending` when
   *  the session is not on screen (the shell holds the reveal until it is,
   *  see use-agent-browser-surface-requests) or the user keeps its panel
   *  closed. Throws when no panel can be asked or the page closes meanwhile. */
  function revealPage(sessionId: string, guest: WebContents, signal?: AbortSignal): Promise<'shown' | 'pending'> {
    return revealBrowserPage(
      {
        sessionIdForGuest: (page) => sessions.sessionIdForGuest(page),
        selectGuest: (id, page) => sessions.selectGuest(id, page),
        resumeAgentFollow: (id) => sessions.resumeAgentFollow(id),
        requestSurface: (id, detail) => requestBrowserSurface(id, true, detail),
        pageId: (page) => state.pageId(page),
        waitUntilShown: host.waitUntilShown,
      },
      sessionId,
      guest,
      REVEAL_SETTLE_MS,
      signal
    );
  }

  /** A failed `open` tells the shell why (its owner conversation's line);
   *  nothing is revealed for it. With no window to tell, there is no line. */
  function reportOpenFailure(sessionId: string, error: string, tabId?: string): void {
    try {
      requestBrowserSurface(sessionId, true, { error, tabId });
    } catch {
      /* the window is gone: the tool reply still carries the failure */
    }
  }

  return { requestBrowserSurface, revealPage, reportOpenFailure, onSurfaceChanged };
}
