/** A person acted on a page from outside the pane's own display client (a
 *  paired client, or native input on a presented page): it is kept like any
 *  page they touched, and no longer a stand-in the host may tidy away. */
import type { WebContents } from 'electron';

import type { DesktopBrowserTakeoverOpenResult, DesktopLoginTakeover } from '../../shared/contract-browser';
import type { GuestChangeReason } from './host-types';
import { sentToPage } from './cookie-jar';
import { type SignInPage, signInAddress } from './imported-sign-in';
import { loginRefusal } from './login-takeover';
import type { ImportedSignIns } from './profile-import';
import { PAGE_ID } from './tabs-target';

export function createUserTakesPage(host: {
  sessionIdForGuest(guest: WebContents): string | undefined;
  claimPage(sessionId: string, guest: WebContents): void;
  retain(guest: WebContents): void;
}): (guest: WebContents) => void {
  return (guest) => {
    host.retain(guest);
    const sessionId = host.sessionIdForGuest(guest);
    if (sessionId) host.claimPage(sessionId, guest);
  };
}

/** The page a takeover asks the user for. `tab`: a list_tabs reference ('' for
 *  the page the agent last drove). `url`: where to open it again ('' unknown).
 *  `login`: a sign-in, whose state the card shows. */
export interface TakeoverPage {
  id: string;
  tab: string;
  url: string;
  login: boolean;
}

export interface HandedOverPageHost {
  /** The session's page `tab` names; throws (or returns null) when none does. */
  resolveTab(sessionId: string, tab: string): WebContents | null;
  agentPage(sessionId: string): { guest: WebContents; turn: number } | null;
  liveGuest(sessionId: string): WebContents | null;
  sessionOf(guest: WebContents): string | undefined;
  selectGuest(sessionId: string, guest: WebContents): void;
  setAgentPage(sessionId: string, guest: WebContents, turn: number): void;
  resumeAgentFollow(sessionId: string): void;
  pageId(guest: WebContents): string;
  /** The session's live pages that `guest` opened. */
  popupsOf(sessionId: string, guest: WebContents): WebContents[];
  /** How many documents the page has committed. */
  commits(guest: WebContents): number;
  crashed(guest: WebContents): boolean;
  /** Keeps the page loaded and running until the returned release. */
  hold(guest: WebContents): () => void;
  /** The agent's passkey fence: whether it is up, down (acknowledged), up again. */
  fence: {
    up(guest: WebContents): boolean;
    lift(guest: WebContents): Promise<void>;
    raise(guest: WebContents): void;
  };
  /** A visible panel of this app draws the page now. */
  onScreen(guest: WebContents): boolean;
  /** The page is the user's from now on: no end of a turn closes it. */
  retain(guest: WebContents): void;
  /** The icon of `url`'s site as a data URL, once the browser has read it. */
  favicon(url: string): string | undefined;
  /** `url` as the browser may load it; throws when it may not. */
  address(url: string, login: boolean): string;
  /** A blank page for a tab that went away, under the id it had when given. */
  reopen(sessionId: string, pageId?: string): Promise<WebContents>;
  /** Starts loading `url`, or the page's own address again when ''. */
  load(guest: WebContents, url: string): void;
  /** An import opened `guest` again: the saved logins cards offer for `pageIds` are for it now. */
  offersFollow(pageIds: string[], guest: WebContents): void;
  close(guest: WebContents): void;
  /** Asks the shell for the conversation's browser panel on this page. */
  reveal(sessionId: string, guest: WebContents | null): void;
  /** Reloads the agent's page when nothing would be lost; settles once it loaded. */
  reload(guest: WebContents): Promise<void>;
  /** Every live page, of any session. */
  pages(): WebContents[];
  /** What the page shows, when opening it again would lose nothing; else null. */
  signInPage(guest: WebContents, signal: AbortSignal): Promise<SignInPage | null>;
  /** The addresses the page's sign-in can be opened at again, best first. */
  signInStarts(guest: WebContents): string[];
  /** The agent of a running turn is on this page. */
  agentWaits(sessionId: string, guest: WebContents): boolean;
  /** What the sign-in card shows of this takeover changed. */
  changed(sessionId: string, state: DesktopLoginTakeover): void;
}

interface HeldPage {
  /** The agent's passkey fence was up when the page was handed over. */
  fenced: boolean;
  release(): void;
}

interface HandedOver extends TakeoverPage {
  /** The tab: fixed as the takeover starts, replaced only by the page opened again after it closed. */
  guest: WebContents | null;
  /** The tab's id, which that page takes: the one asked for while no tab has it. */
  pageId?: string;
  opened: boolean;
  /** The user opened the page from its card, or acted in it. */
  taken: boolean;
  /** Another page of the session committed a document after the tab's last
   *  one: a sign-in may have finished there, unseen by the tab. */
  stale: boolean;
  /** The tab and every popup it, or one of them, opened. */
  pages: Map<WebContents, HeldPage>;
  opening: Promise<DesktopBrowserTakeoverOpenResult> | null;
  told: string;
}

const failed = (message: string): DesktopBrowserTakeoverOpenResult => ({ status: 'failed', message });
const ENDED = 'The request for this page has ended.';
const messageOf = (error: unknown): string => (error instanceof Error ? error.message : String(error));
const blank = (guest: WebContents): boolean => ['', 'about:blank'].includes(guest.getURL());

function sameSite(left: string, right: string): boolean {
  try {
    return new URL(left).origin === new URL(right).origin;
  } catch {
    return false;
  }
}

/** Hands pages of the agent's to the user, one takeover per session. While it
 *  is open the tab and its popups stay loaded, running and free of the agent's
 *  passkey fence, and a page that is alive is neither reloaded nor navigated
 *  (a finished Chrome import apart). The takeover outlives its tab: closed or
 *  crashed, the page can be opened again. */
export function createHandedOverPage(host: HandedOverPageHost) {
  const handed = new Map<string, HandedOver>();
  /** sessionId → the reload that follows its finished takeover. */
  const reloads = new Map<string, Promise<void>>();
  /** The document count each page was last seen at. */
  const seen = new WeakMap<WebContents, number>();
  /** Aborted as the browser goes: what an import began ends there. */
  const closing = new AbortController();

  const tabOf = (sessionId: string, entry: HandedOver): WebContents | null =>
    entry.guest && !entry.guest.isDestroyed() && host.sessionOf(entry.guest) === sessionId ? entry.guest : null;

  /** The user has the page before them. */
  function seenNow(sessionId: string, entry: HandedOver): boolean {
    const tab = tabOf(sessionId, entry);
    return tab !== null && !blank(tab) && !host.crashed(tab) && host.onScreen(tab);
  }

  const refusedPages = (entry: HandedOver): Array<[WebContents, string]> =>
    [...entry.pages.keys()]
      .filter((guest) => !guest.isDestroyed())
      .map((guest): [WebContents, string] => [guest, loginRefusal(guest.getURL())])
      .filter(([, provider]) => provider !== '');

  function stateOf(sessionId: string, entry: HandedOver): DesktopLoginTakeover {
    const tab = tabOf(sessionId, entry);
    const provider = refusedPages(entry)[0]?.[1];
    const favicon = host.favicon(entry.url);
    return {
      id: entry.id,
      opened: entry.opened,
      ...(entry.opened && !entry.taken ? { inView: seenNow(sessionId, entry) } : {}),
      ...(provider ? { refusedProvider: provider } : {}),
      ...(!tab || host.crashed(tab) ? { tabGone: true } : {}),
      ...(favicon ? { favicon } : {}),
    };
  }

  function tell(sessionId: string, entry: HandedOver): void {
    if (!entry.login || handed.get(sessionId) !== entry) return;
    const state = stateOf(sessionId, entry);
    const told = JSON.stringify(state);
    if (told === entry.told) return;
    entry.told = told;
    host.changed(sessionId, state);
  }

  /** `guest` and every popup it has join the hand-over. */
  function keep(sessionId: string, entry: HandedOver, guest: WebContents, fencedOpener = false): void {
    if (guest.isDestroyed() || entry.pages.has(guest)) return;
    seen.set(guest, host.commits(guest));
    const report = () => tell(sessionId, entry);
    const closed = () => {
      entry.pages.get(guest)?.release();
      entry.pages.delete(guest);
      report();
    };
    const unhold = host.hold(guest);
    const events = ['did-navigate', 'did-navigate-in-page', 'did-finish-load'] as const;
    for (const event of events) guest.on(event as 'did-finish-load', report);
    guest.once('destroyed', closed);
    const fenced = fencedOpener || host.fence.up(guest);
    entry.pages.set(guest, {
      fenced,
      release: () => {
        for (const event of events) guest.removeListener(event as 'did-finish-load', report);
        guest.removeListener('destroyed', closed);
        unhold();
      },
    });
    // Lifted already now, and awaited before the page is reported shown.
    void host.fence.lift(guest).catch(() => undefined);
    for (const popup of host.popupsOf(sessionId, guest)) keep(sessionId, entry, popup, fenced);
  }

  function setTab(sessionId: string, entry: HandedOver, guest: WebContents): void {
    entry.guest = guest;
    entry.pageId = host.pageId(guest);
    keep(sessionId, entry, guest);
    inView(sessionId, entry);
  }

  const lifted = (entry: HandedOver) => Promise.all([...entry.pages.keys()].map((guest) => host.fence.lift(guest)));

  /** The user has the sign-in before them, or acted in it (`taken`), without
   *  opening it from its card: it counts as opened, where it is. */
  async function reached(sessionId: string, entry: HandedOver, taken: boolean): Promise<void> {
    if (!entry.login || entry.taken) return;
    if (!entry.opened) {
      try {
        await lifted(entry);
      } catch {
        // As in `show`: the user cannot finish it here, and opening it says why.
        return;
      }
      if (handed.get(sessionId) !== entry) return;
      const tab = tabOf(sessionId, entry);
      if (tab && !entry.opened) host.retain(tab);
      entry.opened = true;
    }
    entry.taken ||= taken;
    tell(sessionId, entry);
  }

  function inView(sessionId: string, entry: HandedOver): void {
    if (seenNow(sessionId, entry)) void reached(sessionId, entry, false);
  }

  /** Every page is the host's again. */
  function release(entry: HandedOver): void {
    for (const [guest, page] of entry.pages) {
      page.release();
      if (page.fenced && !guest.isDestroyed()) host.fence.raise(guest);
    }
    entry.pages.clear();
  }

  function drop(sessionId: string): void {
    const entry = handed.get(sessionId);
    if (!entry) return;
    handed.delete(sessionId);
    release(entry);
  }

  function begin(sessionId: string, takeover: TakeoverPage, guest: WebContents | null): HandedOver {
    drop(sessionId);
    const entry: HandedOver = {
      ...takeover,
      guest: null,
      ...(PAGE_ID.test(takeover.tab) ? { pageId: takeover.tab.toLowerCase() } : {}),
      opened: false,
      taken: false,
      stale: false,
      pages: new Map(),
      opening: null,
      told: '',
    };
    handed.set(sessionId, entry);
    if (guest) setTab(sessionId, entry, guest);
    tell(sessionId, entry);
    return entry;
  }

  /** The page the takeover names: its tab, else the page the agent last drove;
   *  the tab the panel happens to have selected only when there is neither, and
   *  never for a sign-in, which has an address of its own to open. */
  function named(sessionId: string, takeover: TakeoverPage): WebContents | null {
    if (!takeover.tab) {
      return host.agentPage(sessionId)?.guest ?? (takeover.login ? null : host.liveGuest(sessionId));
    }
    const guest = host.resolveTab(sessionId, takeover.tab);
    if (!guest) throw new Error('the session has no such page.');
    return guest;
  }

  /** Loads the takeover's address, or `url` in its place, where there is no live
   *  document: the tab is gone, blank or crashed. */
  async function revive(sessionId: string, entry: HandedOver, url = entry.url): Promise<void> {
    const tab = tabOf(sessionId, entry);
    if (tab) {
      const crashed = host.crashed(tab);
      if (crashed || (blank(tab) && url && !tab.isLoadingMainFrame())) {
        host.load(tab, url ? host.address(url, entry.login) : '');
      }
      return;
    }
    if (!url) return;
    const address = host.address(url, entry.login);
    const guest = await host.reopen(sessionId, entry.pageId);
    if (handed.get(sessionId) !== entry) throw new Error(ENDED);
    setTab(sessionId, entry, guest);
    if (blank(guest) && !guest.isLoadingMainFrame()) host.load(guest, address);
  }

  async function show(sessionId: string, entry: HandedOver): Promise<DesktopBrowserTakeoverOpenResult> {
    try {
      await revive(sessionId, entry);
      try {
        await lifted(entry);
      } catch (error) {
        // A sign-in page whose passkey prompt cannot appear is not one the user can finish.
        if (entry.login) throw error;
      }
      if (handed.get(sessionId) !== entry) return failed(ENDED);
      const guest = tabOf(sessionId, entry);
      if (!guest && entry.url) return failed('The page closed before it could be shown.');
      if (guest) {
        host.selectGuest(sessionId, guest);
        host.setAgentPage(sessionId, guest, host.agentPage(sessionId)?.turn ?? 0);
        host.resumeAgentFollow(sessionId);
        host.retain(guest);
      }
      host.reveal(sessionId, guest);
      entry.opened = true;
      entry.taken = true;
      tell(sessionId, entry);
      const provider = entry.login ? stateOf(sessionId, entry).refusedProvider : undefined;
      return {
        status: provider ? 'refused' : 'shown',
        ...(guest ? { tabId: host.pageId(guest) } : {}),
        ...(provider ? { provider } : {}),
      };
    } catch (error) {
      return failed(messageOf(error));
    }
  }

  /** The imported sign-in is tried where the refused one started. */
  async function restart(sessionId: string, entry: HandedOver): Promise<void> {
    const pageIds = [...entry.pages.keys()].map((guest) => host.pageId(guest));
    if (entry.pageId) pageIds.push(entry.pageId);
    for (const [guest] of refusedPages(entry)) if (guest !== entry.guest) host.close(guest);
    const tab = tabOf(sessionId, entry);
    const start = signInAddress(entry.url);
    if (tab) host.load(tab, host.address(start, entry.login));
    else await revive(sessionId, entry, start);
    const opened = tabOf(sessionId, entry);
    if (opened) host.offersFollow(pageIds, opened);
    tell(sessionId, entry);
  }

  /** The first of `addresses` the browser may open and an imported cookie is sent to, else ''. */
  function addressFor(imported: ImportedSignIns, addresses: string[], login: boolean): string {
    for (const address of addresses) {
      if (!imported.cookies.some((cookie) => sentToPage(cookie, address))) continue;
      try {
        return host.address(address, login);
      } catch {
        // Not one this browser may open.
      }
    }
    return '';
  }

  /** Where the import opens `guest` again, else ''. A sign-in that goes on in a popup is that popup's. */
  function importAddress(guest: WebContents, imported: ImportedSignIns): string {
    const sessionId = guest.isDestroyed() ? undefined : host.sessionOf(guest);
    if (sessionId === undefined || host.popupsOf(sessionId, guest).length) return '';
    const entry = handed.get(sessionId);
    const handedOver = entry?.pages.has(guest) === true;
    if (imported.automatic && !handedOver && !host.agentWaits(sessionId, guest)) return '';
    return addressFor(imported, host.signInStarts(guest), handedOver && entry?.login === true);
  }

  /** Nothing is awaited between the last look at the page and its load. */
  async function reopenLogin(guest: WebContents, imported: ImportedSignIns): Promise<void> {
    if (!importAddress(guest, imported)) return;
    const page = await host.signInPage(guest, closing.signal);
    if (closing.signal.aborted || !page?.asks || !page.idle()) return;
    const address = importAddress(guest, imported);
    if (!address) return;
    host.load(guest, address);
    host.offersFollow([host.pageId(guest)], guest);
  }

  /** A refused sign-in starts over as a whole, or, where that would lose something, page by page. */
  async function reopenRefused(sessionId: string, entry: HandedOver, imported: ImportedSignIns): Promise<void> {
    const pages = [...entry.pages.keys()];
    if (addressFor(imported, [signInAddress(entry.url)], entry.login)) {
      const read = await Promise.all(pages.map((guest) => host.signInPage(guest, closing.signal)));
      if (closing.signal.aborted || handed.get(sessionId) !== entry) return;
      const same = entry.pages.size === pages.length && pages.every((guest) => entry.pages.has(guest));
      if (same && refusedPages(entry).length > 0 && read.every((page) => page?.idle())) {
        await restart(sessionId, entry);
        return;
      }
    }
    await Promise.allSettled(pages.map((guest) => reopenLogin(guest, imported)));
  }

  return {
    /** Takeover `takeover.id` starts: the page it hands over is fixed now,
     *  whatever tabs move later. A named tab that cannot be resolved fails it
     *  (no other page stands in), except a sign-in's, which opens again. */
    capture(sessionId: string, takeover: TakeoverPage): WebContents | null {
      let guest: WebContents | null = null;
      try {
        guest = named(sessionId, takeover);
      } catch (error) {
        if (!takeover.login) {
          drop(sessionId);
          throw new Error(`Cannot hand over tab "${takeover.tab}": ${messageOf(error)}`, { cause: error });
        }
      }
      begin(sessionId, takeover, guest);
      return guest;
    },
    /** The user asked for the page: its tab is selected in the conversation's
     *  browser panel, opened again when it went away. Windows asking at once
     *  share one opening. */
    open(sessionId: string, takeover: TakeoverPage): Promise<DesktopBrowserTakeoverOpenResult> {
      let entry = handed.get(sessionId);
      if (entry?.id !== takeover.id) {
        // This host was not up when the takeover started.
        let guest: WebContents | null = null;
        try {
          guest = named(sessionId, takeover);
        } catch {
          // Opened at its address, or the panel as it is.
        }
        entry = begin(sessionId, takeover, guest);
      }
      const current = entry;
      current.opening ??= show(sessionId, current).finally(() => {
        current.opening = null;
      });
      return current.opening;
    },
    /** Takeover `id` ended, `done` when the user finished it. The agent goes on
     *  in the same page, which reloads only when the sign-in may have finished
     *  outside it and nothing would be lost. */
    end(sessionId: string, id: string, done: boolean): void {
      const entry = handed.get(sessionId);
      if (entry?.id !== id) return;
      const guest = tabOf(sessionId, entry);
      drop(sessionId);
      if (!done || !guest || !entry.stale || host.crashed(guest)) return;
      const work: Promise<void> = host
        .reload(guest)
        .catch(() => undefined)
        .finally(() => {
          if (reloads.get(sessionId) === work) reloads.delete(sessionId);
        });
      reloads.set(sessionId, work);
    },
    /** Settles once the page of the session's last takeover shows what the
     *  agent goes on from. */
    settled: (sessionId: string): Promise<void> => reloads.get(sessionId) ?? Promise.resolve(),
    /** A page's facts changed (host-state's `onChange`). */
    pageChanged(guest: WebContents, reason: GuestChangeReason): void {
      const sessionId = host.sessionOf(guest);
      const entry = sessionId === undefined ? undefined : handed.get(sessionId);
      if (sessionId === undefined || !entry) return;
      if (reason === 'popup') {
        const opener = entry.pages.get(guest);
        if (opener) for (const popup of host.popupsOf(sessionId, guest)) keep(sessionId, entry, popup, opener.fenced);
      } else if (reason === 'document') {
        const commits = host.commits(guest);
        if (commits === (seen.get(guest) ?? 0)) return;
        seen.set(guest, commits);
        // The user, or a paired client, opened the closed tab's address in another one.
        if (!tabOf(sessionId, entry) && sameSite(guest.getURL(), entry.url)) setTab(sessionId, entry, guest);
        entry.stale = guest !== entry.guest;
        inView(sessionId, entry);
      } else if (reason !== 'crash') return;
      tell(sessionId, entry);
    },
    /** What this app's panels draw changed. */
    screenChanged(): void {
      for (const [sessionId, entry] of handed) {
        inView(sessionId, entry);
        tell(sessionId, entry);
      }
    },
    /** A person, on this PC or a paired client, acted in the page (never by scrolling it). */
    personActed(guest: WebContents): void {
      const sessionId = host.sessionOf(guest);
      const entry = sessionId === undefined ? undefined : handed.get(sessionId);
      if (sessionId !== undefined && entry?.pages.has(guest)) void reached(sessionId, entry, true);
    },
    /** The browser learned something of `origin`: its icon, for a sign-in asked for before it was read. */
    siteChanged(origin: string): void {
      for (const [sessionId, entry] of handed) if (sameSite(entry.url, origin)) tell(sessionId, entry);
    },
    /** A Chrome import brought cookies: each login page they are sent to is
     *  opened again where its sign-in started, once, unless that could lose
     *  something. An import nobody asked for leaves the user's own tabs. */
    async signInsImported(imported: ImportedSignIns): Promise<void> {
      if (closing.signal.aborted) return;
      const refused = [...handed].filter(([, entry]) => entry.login && refusedPages(entry).length > 0);
      const theirs = new Set(refused.flatMap(([, entry]) => [...entry.pages.keys()]));
      await Promise.allSettled([
        ...refused.map(([sessionId, entry]) => reopenRefused(sessionId, entry, imported)),
        ...host
          .pages()
          .filter((guest) => !theirs.has(guest))
          .map((guest) => reopenLogin(guest, imported)),
      ]);
    },
    /** Sessions with a hand-over open. */
    tracked: (): number => handed.size,
    /** The browser goes: the takeovers stay, their pages do not. */
    dispose(): void {
      closing.abort();
      const entries = [...handed];
      handed.clear();
      for (const [sessionId, entry] of entries) {
        release(entry);
        if (!entry.login) continue;
        const unseen = entry.opened && !entry.taken ? { inView: false } : {};
        host.changed(sessionId, { id: entry.id, opened: entry.opened, ...unseen, tabGone: true });
      }
    },
  };
}
