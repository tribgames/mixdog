// A session's pages may stand in several windows: its panel in the main window, and the parts of it in windows of their
// own. Each such place is a viewer. The main window's is named by the session id alone; every page stands with one viewer,
// and nothing about a page changes when its viewer does: only where it is shown.
import type { WebContents } from 'electron';

import type { SeparatePart } from '../../shared/separate-window';
import type { BrowserIpcHost } from '../ipc-browser';
import type { BrowserSessionRegistry } from './session-registry';
import type { SessionTabStrip } from './tabs-close-result';

export interface BrowserPart {
  kind: 'browser';
  sessionId: string;
  tabIds?: string[];
}

export const isBrowserPart = (part: SeparatePart): part is BrowserPart => part.kind === 'browser';

const PART_VIEWER = /^(.+)--part-(?:all|p\d+)$/;

/** The viewer of a part: a tab stands in one window at a time, so its first tab names it. */
export function browserPartViewer({ sessionId, tabIds }: BrowserPart): string {
  const first = tabIds?.[0] ?? 'all';
  if (tabIds?.length && !/^p\d+$/.test(first)) throw new TypeError('A browser tab id is invalid.');
  return `${sessionId}--part-${first}`;
}

/** What a separate window reaches of the host: its own part, under the session id its page knows. */
export function browserPartHost(host: BrowserIpcHost, part: BrowserPart): BrowserIpcHost {
  const viewer = browserPartViewer(part);
  const own = (sessionId: string): string => {
    if (sessionId !== part.sessionId) throw new Error('This browser window shows another session.');
    return viewer;
  };
  return {
    ...host,
    browserPageFrame: async (sessionId, ...args) => host.browserPageFrame(own(sessionId), ...args),
    browserPageControl: async (sessionId, ...args) => host.browserPageControl(own(sessionId), ...args),
    browserPageMetadata: async (sessionId) => host.browserPageMetadata(own(sessionId)),
    browserPresentNative: (sessionId, rect) => host.browserPresentNative(own(sessionId), rect),
    setGuestActive: (sessionId, ...args) => host.setGuestActive(own(sessionId), ...args),
    browserPanelShown: (sessionId, ...args) => host.browserPanelShown(own(sessionId), ...args),
    configureGuestViewport: async (sessionId, ...args) => host.configureGuestViewport(own(sessionId), ...args),
    browserCredentialSuggestions: async (sessionId) => host.browserCredentialSuggestions(own(sessionId)),
    // A takeover's fill is bound to its page by the session, wherever that stands.
    browserCredentialFill: async (sessionId, credentialId, fillId) =>
      host.browserCredentialFill(fillId ? own(sessionId) && sessionId : own(sessionId), credentialId, fillId),
  };
}

interface PartView<W> {
  viewer: string;
  sessionId: string;
  window: W;
  /** The tabs that stand in it, with those opened from them; null: every page of the session. */
  tabs: Set<string> | null;
  /** The tabs it was opened with, which the main window's own strip leaves out. */
  named: ReadonlySet<string>;
}

export interface BrowserPartViewsHost<W> {
  sessions: Pick<
    BrowserSessionRegistry,
    'sessionIdForGuest' | 'currentGuest' | 'selectGuest' | 'visibleGuests' | 'backgroundPages' | 'agentPage'
  >;
  pageId(guest: WebContents): string;
  mainWindow: W;
  /** The last page of a part is gone, not the session's. */
  emptied(sessionId: string, window: W): void;
  raise(window: W): void;
}

export function createBrowserPartViews<W>(host: BrowserPartViewsHost<W>) {
  const { sessions, pageId } = host;
  const views = new Map<string, PartView<W>>();
  /** The page each viewer showed last: the session's selected page may stand with another. */
  const lasts = new Map<string, WebContents>();
  const movedListeners = new Set<(sessionId: string, guests: readonly WebContents[], ended?: string) => void>();

  const viewsOf = (sessionId: string): PartView<W>[] =>
    views.size ? [...views.values()].filter((view) => view.sessionId === sessionId) : [];
  const pagesOf = (sessionId: string): WebContents[] =>
    [
      ...sessions.visibleGuests(sessionId),
      ...[...sessions.backgroundPages(sessionId).values()].map((page) => page.guest),
    ].filter((guest) => !guest.isDestroyed());

  /** The window of its own that has the tab; null: the main window's panel. */
  function holding(sessionId: string, tabId: string): PartView<W> | null {
    const own = viewsOf(sessionId);
    return own.find((view) => view.tabs?.has(tabId)) ?? own.find((view) => !view.tabs) ?? null;
  }
  const holderOf = (guest: WebContents): PartView<W> | null => {
    const sessionId = views.size ? sessions.sessionIdForGuest(guest) : undefined;
    return sessionId === undefined ? null : holding(sessionId, pageId(guest));
  };

  const isGone = (viewer: string): boolean => PART_VIEWER.test(viewer) && !views.has(viewer);
  function sessionOf(viewer: string): string {
    if (isGone(viewer)) throw new Error('This browser window has closed.');
    return views.get(viewer)?.sessionId ?? viewer;
  }
  const viewerOf = (guest: WebContents): string | undefined =>
    holderOf(guest)?.viewer ?? sessions.sessionIdForGuest(guest);

  /** The page the viewer shows. The main window's panel goes on showing the session's selected page while all of them
   *  stand elsewhere: until it folds it has no other, and it must not make one. */
  function currentGuest(viewer: string): WebContents | null {
    if (isGone(viewer)) return null;
    const view = views.get(viewer) ?? null;
    const sessionId = view?.sessionId ?? viewer;
    const selected = sessions.currentGuest(sessionId);
    if (!viewsOf(sessionId).length) return selected;
    const last = lasts.get(viewer);
    const own = pagesOf(sessionId).filter((guest) => holderOf(guest) === view);
    const shown = own.find((guest) => guest === selected) ?? own.find((guest) => guest === last) ?? own[0];
    if (shown) {
      lasts.set(viewer, shown);
      return shown;
    }
    lasts.delete(viewer);
    return view ? null : selected;
  }

  function announce(sessionId: string, guests: readonly WebContents[], ended?: string): void {
    for (const listener of movedListeners) listener(sessionId, guests, ended);
  }

  return {
    isGone,
    sessionOf,
    viewerOf,
    currentGuest,
    /** The window the viewer is in; null once it closed. */
    windowOf: (viewer: string): W | null => (isGone(viewer) ? null : (views.get(viewer)?.window ?? host.mainWindow)),
    windowOfGuest: (guest: WebContents): W => holderOf(guest)?.window ?? host.mainWindow,
    /** Tabs were taken out into its window, and none of them is left: no page is made for want of them. */
    emptied(viewer: string): boolean {
      const tabs = views.get(viewer)?.tabs;
      return Boolean(tabs) && !currentGuest(viewer);
    },
    /** Whether the viewer has the page, and with it its size and zoom. */
    has: (viewer: string, guest: WebContents): boolean => viewerOf(guest) === viewer,
    /** The agent's page, for the viewer that has it. */
    agentPage(viewer: string) {
      const page = sessions.agentPage(sessionOf(viewer));
      return page && viewerOf(page.guest) === viewer ? page : null;
    },
    /** The window of its own the session's page (`tabId`, else its selected one) stands in. */
    apart(sessionId: string, tabId?: string): { whole: boolean; raise(): void } | null {
      const selected = tabId ?? (views.size ? sessions.currentGuest(sessionId) : null);
      if (!selected) return null;
      const view = typeof selected === 'string' ? holding(sessionId, selected) : holderOf(selected);
      return view && { whole: !view.tabs, raise: () => host.raise(view.window) };
    },
    onMoved(listener: (sessionId: string, guests: readonly WebContents[], ended?: string) => void): void {
      movedListeners.add(listener);
    },

    /** The part stands in `window` from now on. */
    open(part: BrowserPart, window: W): void {
      const { sessionId, tabIds } = part;
      const viewer = browserPartViewer(part);
      const before = currentGuest(sessionId);
      const there = new Set(pagesOf(sessionId).map(pageId));
      const named = new Set(tabIds);
      const tabs = tabIds?.length ? new Set(tabIds.filter((id) => there.has(id))) : null;
      if (before) lasts.set(sessionId, before);
      views.set(viewer, { viewer, sessionId, window, tabs, named });
      announce(
        sessionId,
        pagesOf(sessionId).filter((guest) => viewerOf(guest) === viewer)
      );
    },
    /** Its window is about to go: its pages are the main window's again, each in its old place, and the one it showed is
     *  shown there. */
    close(part: BrowserPart): void {
      const viewer = browserPartViewer(part);
      const view = views.get(viewer);
      if (!view) return;
      const shown = lasts.has(viewer) ? currentGuest(viewer) : null;
      const guests = pagesOf(view.sessionId).filter((guest) => holderOf(guest) === view);
      views.delete(viewer);
      lasts.delete(viewer);
      if (shown) sessions.selectGuest(view.sessionId, shown);
      if (!viewsOf(view.sessionId).length) lasts.delete(view.sessionId);
      announce(view.sessionId, guests, viewer);
    },
    /** `guest` was opened from `opener`: it stands beside it. */
    join(opener: WebContents, guest: WebContents): void {
      holderOf(opener)?.tabs?.add(pageId(guest));
    },
    /** A page the host made: once it closes, a part it was the last of has nothing left to show. */
    watch(guest: WebContents): void {
      guest.once('destroyed', () => {
        const id = pageId(guest);
        for (const [viewer, last] of lasts) if (last === guest) lasts.delete(viewer);
        for (const view of [...views.values()]) {
          if (view.tabs?.delete(id) && !view.tabs.size) host.emptied(view.sessionId, view.window);
        }
      });
    },
    /** A part whose tabs were all closed before its window could show them. */
    panelShown(viewer: string, shown: boolean): void {
      const view = views.get(viewer);
      if (shown && view?.tabs && !view.tabs.size) host.emptied(view.sessionId, view.window);
    },

    /** The session's strip as one viewer sees and drives it. */
    strip(tabs: SessionTabStrip) {
      const marked = (viewer: string, keep: (holder: PartView<W> | null, id: string) => boolean) => {
        const sessionId = sessionOf(viewer);
        const list = tabs.list(sessionId);
        if (!viewsOf(sessionId).length) return list;
        const current = currentGuest(viewer);
        return list
          .filter(({ id }) => keep(holding(sessionId, id), id))
          .map((tab) => ({ ...tab, active: tab.webContentsId === current?.id }));
      };
      const own = (viewer: string) => {
        const view = views.get(viewer) ?? null;
        return marked(viewer, (holder) => holder === view);
      };
      return {
        list: own,
        /** The main window's strip hides the tabs its windows were opened with by itself, and tells by them that none is
         *  left in the panel: it is given those too, but not what was opened from them there. */
        shown: (viewer: string) =>
          views.has(viewer) ? own(viewer) : marked(viewer, (holder, id) => !holder?.tabs || holder.named.has(id)),
        restore: (viewer: string) => tabs.restore?.(sessionOf(viewer)) ?? Promise.resolve(),
        select(viewer: string, tabId: string, follow?: Parameters<SessionTabStrip['select']>[2]): void {
          const sessionId = sessionOf(viewer);
          tabs.select(sessionId, tabId, follow);
          const holder = holding(sessionId, tabId);
          // Kept as its window's own page before another window's pick becomes the session's.
          currentGuest(holder?.viewer ?? sessionId);
          if (holder && holder.viewer !== viewer && follow !== 'agent') host.raise(holder.window);
        },
        create(viewer: string, requestId?: string): void {
          const sessionId = sessionOf(viewer);
          const before = new Set(pagesOf(sessionId));
          tabs.create(sessionId, requestId);
          const created = sessions.currentGuest(sessionId);
          if (created && !before.has(created)) views.get(viewer)?.tabs?.add(pageId(created));
          currentGuest(viewer);
        },
        close: (viewer: string, tabId: string) => tabs.close(sessionOf(viewer), tabId),
        isReplacement: (viewer: string, tabId: string) => tabs.isReplacement?.(sessionOf(viewer), tabId) ?? false,
      };
    },
  };
}

export type BrowserPartViews<W> = ReturnType<typeof createBrowserPartViews<W>>;

/** The app's separate windows (main/separate/registry.ts), as the browser host follows them. */
export interface BrowserPartWindows {
  list(): ReadonlyArray<{ part: SeparatePart }>;
  /** The page of the window whose part `matches`. */
  holder(matches: (part: SeparatePart) => boolean): number | null;
  /** `closed` comes while the window still stands. */
  watch(watcher: (change: { type: string; part: SeparatePart; contentsId: number }) => void): () => void;
}

/** Follows the browser parts among the separate windows, those open already first. */
export function followBrowserParts<W>(
  views: Pick<BrowserPartViews<W>, 'open' | 'close'>,
  windows: BrowserPartWindows,
  windowOf: (contentsId: number) => W | null
): () => void {
  const opened = (part: SeparatePart, contentsId: number): void => {
    const window = isBrowserPart(part) ? windowOf(contentsId) : null;
    if (window && isBrowserPart(part)) views.open(part, window);
  };
  const stop = windows.watch(({ type, part, contentsId }) => {
    if (type === 'opened') opened(part, contentsId);
    else if (type === 'closed' && isBrowserPart(part)) views.close(part);
  });
  for (const { part } of windows.list()) {
    const contentsId = windows.holder((held) => held === part);
    if (contentsId !== null) opened(part, contentsId);
  }
  return stop;
}
