// A session's pages may stand in several windows: its panel in the window that has the conversation (the main one, or the
// conversation's own), and the parts of it in windows of their own. Each such place is a viewer. The main window's is
// named by the session id alone; every page stands with one viewer, and nothing about a page changes when its viewer
// does: only where it is shown.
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

/** What shows pages in a window of its own: the browser, or a conversation with its panel beside it. */
export type BrowserViewPart = BrowserPart | { kind: 'conversation'; sessionId: string };

export const isBrowserViewPart = (part: SeparatePart): part is BrowserViewPart =>
  part.kind === 'browser' || part.kind === 'conversation';

const PART_VIEWER = /^(.+)--part-(all|conversation|p\d+)$/;

export const isBrowserTabId = (id: string): boolean => /^p\d+$/.test(id);

/** The viewer of a part: a tab stands in one window at a time, so its first tab names it. */
export function browserPartViewer(part: BrowserViewPart): string {
  if (part.kind === 'conversation') return `${part.sessionId}--part-conversation`;
  const { sessionId, tabIds } = part;
  const first = tabIds?.[0] ?? 'all';
  if (tabIds?.length && !isBrowserTabId(first)) throw new TypeError('A browser tab id is invalid.');
  return `${sessionId}--part-${first}`;
}

/** The conversations a session works for, nearest first: a sub-agent's parents. None for a session of its own. */
export type ConversationsOver = (sessionId: string) => readonly string[];
const NONE: ConversationsOver = () => [];

/** What a separate window reaches of the host: the part it has now, and the sub-agents of its conversation, each under the
 *  session id its page knows. */
export function browserPartHost(
  host: BrowserIpcHost,
  shows: () => BrowserViewPart,
  over: ConversationsOver = NONE
): BrowserIpcHost {
  const own = (sessionId: string): string => {
    const part = shows();
    if (sessionId === part.sessionId) return browserPartViewer(part);
    if (part.kind !== 'conversation' || !over(sessionId).includes(part.sessionId))
      throw new Error('This browser window shows another session.');
    return browserPartViewer({ kind: 'conversation', sessionId });
  };
  return {
    ...host,
    releaseSession: (sessionId, ...args) => {
      own(sessionId);
      return host.releaseSession(sessionId, ...args);
    },
    browserPageFrame: async (sessionId, ...args) => host.browserPageFrame(own(sessionId), ...args),
    browserPageControl: async (sessionId, ...args) => host.browserPageControl(own(sessionId), ...args),
    browserPageMetadata: async (sessionId) => host.browserPageMetadata(own(sessionId)),
    browserPresentNative: (sessionId, ...args) => host.browserPresentNative(own(sessionId), ...args),
    browserLeaveFullscreen: (sessionId) => host.browserLeaveFullscreen(own(sessionId)),
    setGuestActive: (sessionId, ...args) => host.setGuestActive(own(sessionId), ...args),
    browserPanelShown: (sessionId, ...args) => host.browserPanelShown(own(sessionId), ...args),
    configureGuestViewport: async (sessionId, ...args) => host.configureGuestViewport(own(sessionId), ...args),
    browserCredentialSuggestions: async (sessionId) => host.browserCredentialSuggestions(own(sessionId)),
    // A takeover's fill is bound to its page by the session, wherever that stands.
    browserCredentialFill: async (sessionId, credentialId, fillId) =>
      host.browserCredentialFill(fillId ? own(sessionId) && sessionId : own(sessionId), credentialId, fillId),
  };
}

/** The host as the window of `part` is given it; `shows` is the part it has by then. */
export const separateBrowserHost = (
  host: BrowserIpcHost,
  part: SeparatePart,
  shows: () => SeparatePart = () => part,
  over?: ConversationsOver
): BrowserIpcHost => (isBrowserViewPart(part) ? browserPartHost(host, () => shows() as BrowserViewPart, over) : host);

interface PartView<W> {
  viewer: string;
  sessionId: string;
  window: W;
  /** The window has the conversation: its panel is what the main window's was. */
  home: boolean;
  /** The tabs that stand in it, with those opened from them; null: every page of the session. */
  tabs: Set<string> | null;
  /** The tabs it was opened with, which the main window's own strip leaves out. */
  named: ReadonlySet<string>;
  /** What its page is told once it is up; null from then on. */
  waiting: (() => void)[] | null;
  /** Of a sub-agent: the view of the conversation it works for, in whose window its panel is. */
  host?: PartView<W>;
}

export interface BrowserPartViewsHost<W> {
  sessions: Pick<
    BrowserSessionRegistry,
    | 'sessionIdForGuest'
    | 'sessionIds'
    | 'currentGuest'
    | 'selectGuest'
    | 'visibleGuests'
    | 'backgroundPages'
    | 'agentPage'
  >;
  pageId(guest: WebContents): string;
  mainWindow: W;
  /** The last page of a part is gone, not the session's. */
  emptied(sessionId: string, window: W): void;
  raise(window: W): void;
  over?: ConversationsOver;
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

  const conversationView = (sessionId: string) =>
    views.get(browserPartViewer({ kind: 'conversation', sessionId })) ?? null;
  /** Sub-agents whose panel the main window shows: the last window to open it has it. */
  const inMain = new Set<string>();
  /** The panel of the session's conversation: a sub-agent's is in the window of the one it works for. */
  function homeView(sessionId: string): PartView<W> | null {
    const own = conversationView(sessionId);
    if (own || !views.size || inMain.has(sessionId)) return own;
    for (const id of host.over?.(sessionId) ?? []) {
      const above = conversationView(id);
      if (!above) continue;
      const viewer = browserPartViewer({ kind: 'conversation', sessionId });
      const { window } = above;
      const root = above.host ?? above;
      views.set(viewer, {
        viewer,
        sessionId,
        window,
        home: true,
        tabs: null,
        named: new Set(),
        waiting: null,
        host: root,
      });
      const selected = sessions.currentGuest(sessionId);
      if (selected) lasts.set(viewer, selected);
      announceOf(viewer, sessionId);
      return views.get(viewer) ?? null;
    }
    return null;
  }
  const wholeView = (sessionId: string) => viewsOf(sessionId).find((view) => !view.home && !view.tabs) ?? null;
  /** The window of its own that has the tab; null: the main window's panel. */
  function holding(sessionId: string, tabId: string): PartView<W> | null {
    return (
      viewsOf(sessionId).find((view) => view.tabs?.has(tabId)) ?? wholeView(sessionId) ?? homeView(sessionId) ?? null
    );
  }
  const holderOf = (guest: WebContents): PartView<W> | null => {
    const sessionId = views.size ? sessions.sessionIdForGuest(guest) : undefined;
    return sessionId === undefined ? null : holding(sessionId, pageId(guest));
  };

  function isGone(viewer: string): boolean {
    const [, sessionId, which] = PART_VIEWER.exec(viewer) ?? [];
    return Boolean(which) && !views.has(viewer) && !(which === 'conversation' && homeView(sessionId));
  }
  function sessionOf(viewer: string): string {
    if (isGone(viewer)) throw new Error('This browser window has closed.');
    return views.get(viewer)?.sessionId ?? viewer;
  }
  const viewerOf = (guest: WebContents): string | undefined =>
    holderOf(guest)?.viewer ?? sessions.sessionIdForGuest(guest);

  /** The page the viewer shows. The conversation's panel, and the main window's, goes on showing the session's selected
   *  page while all of them stand elsewhere: until it folds it has no other, and it must not make one. */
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
    return view && !view.home ? null : selected;
  }

  function announce(sessionId: string, guests: readonly WebContents[], ended?: string): void {
    for (const listener of movedListeners) listener(sessionId, guests, ended);
  }
  function announceOf(viewer: string, sessionId: string): void {
    announce(
      sessionId,
      pagesOf(sessionId).filter((guest) => viewerOf(guest) === viewer)
    );
  }
  /** The view is no more: its pages are the panel's again, each in its old place, and the one it showed is shown there. */
  function end(view: PartView<W>): void {
    const { viewer, sessionId } = view;
    const shown = lasts.has(viewer) ? currentGuest(viewer) : null;
    const guests = pagesOf(sessionId).filter((guest) => holderOf(guest) === view);
    views.delete(viewer);
    lasts.delete(viewer);
    // The panel moves with its conversation; what other windows of the session show stays picked.
    if (shown && view.home && viewsOf(sessionId).length) lasts.set(sessionId, shown);
    else if (shown) sessions.selectGuest(sessionId, shown);
    if (!viewsOf(sessionId).length) lasts.delete(sessionId);
    announce(sessionId, guests, viewer);
    for (const tell of view.waiting ?? []) tell();
  }

  return {
    isGone,
    sessionOf,
    viewerOf,
    currentGuest,
    /** The window the viewer is in; null once it closed. */
    windowOf: (viewer: string): W | null => (isGone(viewer) ? null : (views.get(viewer)?.window ?? host.mainWindow)),
    windowOfGuest: (guest: WebContents): W => holderOf(guest)?.window ?? host.mainWindow,
    /** Whether that window answers the app's shortcuts: one with nothing but the browser does not. */
    hasAppKeys: (guest: WebContents): boolean => holderOf(guest)?.home !== false,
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
      return view && !view.home ? { whole: !view.tabs, raise: () => host.raise(view.window) } : null;
    },
    /** The conversation's own window, asked for the session's panel instead of the main one. */
    home(sessionId: string): { window: W; raise(): void; whenUp(tell: () => void): void } | null {
      const view = homeView(sessionId);
      return (
        view && {
          window: view.window,
          raise: () => host.raise(view.window),
          whenUp: (tell) => {
            const { waiting } = view.host ?? view;
            if (waiting) waiting.push(tell);
            else tell();
          },
        }
      );
    },
    /** The page in the part's window is up. */
    up(part: BrowserViewPart): void {
      const view = views.get(browserPartViewer(part));
      const told = view?.waiting ?? [];
      if (view) view.waiting = null;
      for (const tell of told) tell();
    },
    /** The window that shows the session's whole panel and nothing else. */
    wholeWindow: (sessionId: string): W | null => wholeView(sessionId)?.window ?? null,
    onMoved(listener: (sessionId: string, guests: readonly WebContents[], ended?: string) => void): void {
      movedListeners.add(listener);
    },

    /** The part stands in `window` from now on; `up` is false while its page still loads. */
    open(part: BrowserViewPart, window: W, up = true): void {
      const { sessionId } = part;
      const home = part.kind === 'conversation';
      const tabIds = home ? undefined : part.tabIds;
      const viewer = browserPartViewer(part);
      const panel = homeView(sessionId)?.viewer ?? sessionId;
      const before = currentGuest(panel);
      const there = new Set(pagesOf(sessionId).map(pageId));
      const named = new Set(tabIds);
      const tabs = tabIds?.length ? new Set(tabIds.filter((id) => there.has(id))) : null;
      if (before) lasts.set(home ? viewer : panel, before);
      views.set(viewer, { viewer, sessionId, window, home, tabs, named, waiting: up ? null : [] });
      if (before && viewerOf(before) === viewer) lasts.set(viewer, before);
      announceOf(viewer, sessionId);
      // The pages of its sub-agents go with it.
      if (home) for (const id of sessions.sessionIds()) if (id !== sessionId) homeView(id);
    },
    /** Its window is about to go: its pages are the panel's again, each in its old place, and the one it showed is shown
     *  there. */
    close(part: BrowserViewPart): void {
      const view = views.get(browserPartViewer(part));
      if (!view) return;
      const below = [...views.values()].filter((other) => other.host === view);
      end(view);
      for (const other of below) end(other);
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
    panelShown(viewer: string, shown: boolean): void {
      const [, sessionId = viewer, which] = PART_VIEWER.exec(viewer) ?? [];
      if (which === 'conversation' && shown) {
        inMain.delete(sessionId);
        homeView(sessionId);
      } else if (!which && !shown) inMain.delete(sessionId);
      else if (!which && host.over?.(sessionId).length) {
        inMain.add(sessionId);
        const there = conversationView(sessionId);
        if (there?.host) end(there);
      }
      const view = views.get(viewer);
      // A part whose tabs were all closed before its window could show them.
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
  /** What a session's panel stands beside where it has no window: `ConversationsOver`. */
  over?: ConversationsOver;
  /** `closed` comes while the window still stands. */
  watch(watcher: (change: { type: string; part: SeparatePart; contentsId: number }) => void): () => void;
}

/** Follows the separate windows that show pages, those open already first. */
export function followBrowserParts<W>(
  views: Pick<BrowserPartViews<W>, 'open' | 'up' | 'close'>,
  windows: BrowserPartWindows,
  windowOf: (contentsId: number) => W | null
): () => void {
  const opened = (part: SeparatePart, contentsId: number, up: boolean): void => {
    const window = isBrowserViewPart(part) ? windowOf(contentsId) : null;
    if (window && isBrowserViewPart(part)) views.open(part, window, up);
  };
  const stop = windows.watch(({ type, part, contentsId }) => {
    if (type === 'opened') opened(part, contentsId, false);
    else if (!isBrowserViewPart(part)) return;
    else if (type === 'live') views.up(part);
    else if (type === 'closed') views.close(part);
  });
  for (const { part } of windows.list()) {
    const contentsId = windows.holder((held) => held === part);
    if (contentsId !== null) opened(part, contentsId, true);
  }
  return stop;
}
