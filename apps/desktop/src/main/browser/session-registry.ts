import type { WebContents } from 'electron';

import { selectAndRefreshActiveBrowserGuest } from './tab-policy';
import type { BackgroundPage } from './tabs-contract';

export const DEFAULT_BROWSER_SESSION_ID = 'browser';

export function browserSessionId(value: unknown): string {
  if (value === undefined || value === null || value === '') {
    return DEFAULT_BROWSER_SESSION_ID;
  }
  if (typeof value !== 'string') {
    throw new TypeError('browser session_id must be a string');
  }
  const sessionId = value.trim();
  if (!sessionId || sessionId.length > 256 || !/^[A-Za-z0-9_-]+$/.test(sessionId)) {
    throw new TypeError('browser session_id is invalid');
  }
  return sessionId;
}

type GuestWaiter = (guest: WebContents) => void;

/** Hold a popup's opener weakly and drop it once the guest is destroyed,
 *  so a surviving popup never pins a closed opener WebContents in memory. */
function setWeakOpener(page: BackgroundPage, initial: WebContents): void {
  let ref: WeakRef<WebContents> | undefined = new WeakRef(initial);
  Object.defineProperty(page, 'opener', {
    configurable: true,
    enumerable: true,
    get(): WebContents | undefined {
      const opener = ref?.deref();
      if (!opener || opener.isDestroyed()) {
        ref = undefined;
        return undefined;
      }
      return opener;
    },
    set(next: WebContents | undefined) {
      ref = next && !next.isDestroyed() ? new WeakRef(next) : undefined;
    },
  });
}

type SessionTurnState = {
  /** Turn numbers currently running for this session. */
  live: Set<number>;
  /** Highest turn number that has finished on this link (0 after link reset). */
  finishedTurn: number;
  /** When the session last had no live turn after a finish; undefined while any turn is live. */
  finishedAt?: number;
};

export class BrowserSessionRegistry {
  private readonly visibleOrder: WebContents[] = [];
  private readonly sessionByGuest = new Map<WebContents, string>();
  private readonly activeBySession = new Map<string, WebContents>();
  private readonly waitersBySession = new Map<string, Set<GuestWaiter>>();
  private readonly agentPageBySession = new Map<string, { guest: WebContents; turn: number }>();
  /** The turn whose agent page the user stopped the panels from following. */
  private readonly followPausedTurn = new Map<string, number>();
  private readonly backgroundsBySession = new Map<string, Map<string, BackgroundPage>>();
  private readonly turnBySession = new Map<string, SessionTurnState>();
  private readonly turnFinishedListeners = new Set<(sessionId: string, turn: number) => void>();
  private readonly turnForgottenListeners = new Set<(sessionId: string) => void>();
  private readonly lastPageGoneListeners = new Set<(sessionId: string) => void>();

  constructor(private readonly onDiagnostic?: (event: string, data: Record<string, unknown>) => void) {}

  /** A turn started: the session is live while it runs. Non-positive turn ids
   *  (turn-less commands like status/list) never start or reopen a turn, and a
   *  turn already finished changes nothing. */
  beginTurn(sessionId: string, turn: number): void {
    if (!Number.isSafeInteger(turn) || turn <= 0) return;
    const current = this.turnBySession.get(sessionId);
    if (!current) {
      this.turnBySession.set(sessionId, { live: new Set([turn]), finishedTurn: 0 });
      this.onDiagnostic?.('browser-turn-begin', { session: sessionId.slice(-8), turn });
      return;
    }
    if (current.live.has(turn) || turn <= current.finishedTurn) return;
    current.live.add(turn);
    current.finishedAt = undefined;
    this.onDiagnostic?.('browser-turn-begin', { session: sessionId.slice(-8), turn });
  }

  finishTurn(sessionId: string, turn: number, now = Date.now()): void {
    if (!Number.isSafeInteger(turn) || turn <= 0) return;
    const current = this.turnBySession.get(sessionId);
    if (!current) {
      this.turnBySession.set(sessionId, { live: new Set(), finishedTurn: turn, finishedAt: now });
      this.announceTurnFinished(sessionId, turn);
      return;
    }
    if (current.live.has(turn)) {
      for (const live of current.live) if (live <= turn) current.live.delete(live);
      current.finishedTurn = Math.max(current.finishedTurn, turn);
      if (current.live.size === 0) current.finishedAt = now;
      this.announceTurnFinished(sessionId, turn, { liveTurns: current.live.size });
      return;
    }
    if (current.live.size > 0 || turn <= current.finishedTurn) return;
    current.finishedTurn = turn;
    current.finishedAt = now;
    this.announceTurnFinished(sessionId, turn);
  }

  private announceTurnFinished(sessionId: string, turn: number, detail?: Record<string, unknown>): void {
    this.onDiagnostic?.('browser-turn-finish', { session: sessionId.slice(-8), turn, ...detail });
    for (const listener of this.turnFinishedListeners) listener(sessionId, turn);
  }

  /** The core link that numbered the session's turns closed: a live turn ends
   *  now, and every turn of the next link, which counts from 1 again, is newer. */
  endLinkTurns(sessionId: string, now = Date.now()): void {
    const current = this.turnBySession.get(sessionId);
    if (!current) return;
    const endedLive = [...current.live];
    current.live.clear();
    current.finishedTurn = 0;
    current.finishedAt ??= now;
    if (!endedLive.length) return;
    this.announceTurnFinished(sessionId, Math.max(...endedLive), { reason: 'link-closed' });
  }

  forgetTurn(sessionId: string): void {
    this.turnBySession.delete(sessionId);
    for (const listener of this.turnForgottenListeners) listener(sessionId);
  }

  /** When the session's latest turn finished; undefined while one is live or none is known. */
  turnFinishedAt(sessionId: string): number | undefined {
    const current = this.turnBySession.get(sessionId);
    return current && current.live.size === 0 ? current.finishedAt : undefined;
  }

  /** Whether a turn of the session has started and not finished. */
  turnLive(sessionId: string): boolean {
    const current = this.turnBySession.get(sessionId);
    return current !== undefined && current.live.size > 0;
  }

  /** `turn` is the turn that finished (older turns of the session are over too). */
  onTurnFinished(listener: (sessionId: string, turn: number) => void): void {
    this.turnFinishedListeners.add(listener);
  }

  /** The session was released (`forgetTurn`): per-turn state kept for it elsewhere can go. */
  onTurnForgotten(listener: (sessionId: string) => void): void {
    this.turnForgottenListeners.add(listener);
  }

  /** A page left the session (closed by anyone, or its window went away) and
   *  none is left: visible or background. */
  onLastPageGone(listener: (sessionId: string) => void): void {
    this.lastPageGoneListeners.add(listener);
  }

  private notifyIfLastPageGone(sessionId: string): void {
    if (this.visibleGuests(sessionId).length) return;
    for (const page of this.backgroundPages(sessionId).values()) {
      if (!page.window.isDestroyed() && !page.guest.isDestroyed()) return;
    }
    for (const listener of this.lastPageGoneListeners) listener(sessionId);
  }

  private setActiveGuest(sessionId: string, guest: WebContents | null | undefined): void {
    if (guest) this.activeBySession.set(sessionId, guest);
    else this.activeBySession.delete(sessionId);
  }

  registerVisibleGuest(guest: WebContents): void {
    if (!this.visibleOrder.includes(guest)) this.visibleOrder.push(guest);
  }

  unregisterVisibleGuest(guest: WebContents): void {
    const index = this.visibleOrder.indexOf(guest);
    if (index >= 0) this.visibleOrder.splice(index, 1);
    const sessionId = this.sessionByGuest.get(guest);
    this.sessionByGuest.delete(guest);
    this.forgetAgentPage(guest);
    if (!sessionId) return;
    this.forgetOpener(guest, sessionId);
    if (this.activeBySession.get(sessionId) === guest) {
      const fallback =
        this.visibleGuests(sessionId)[0] ??
        [...this.backgroundPages(sessionId).values()].find((page) => !page.guest.isDestroyed())?.guest;
      this.setActiveGuest(sessionId, fallback);
    }
    this.notifyIfLastPageGone(sessionId);
  }

  bindVisibleGuest(sessionId: string, webContentsId: number, active: boolean): WebContents | null {
    const guest =
      this.visibleOrder.find((candidate) => !candidate.isDestroyed() && candidate.id === webContentsId) ?? null;
    if (!guest) return this.liveGuest(sessionId);

    const previousSessionId = this.sessionByGuest.get(guest);
    if (previousSessionId && previousSessionId !== sessionId) {
      this.forgetAgentPage(guest);
      this.forgetOpener(guest, previousSessionId);
    }
    if (previousSessionId && previousSessionId !== sessionId && this.activeBySession.get(previousSessionId) === guest) {
      const fallback = this.visibleGuests(previousSessionId).find((candidate) => candidate !== guest);
      this.setActiveGuest(previousSessionId, fallback);
    }
    this.sessionByGuest.set(guest, sessionId);

    const selected = selectAndRefreshActiveBrowserGuest(
      this.visibleGuests(sessionId),
      this.activeBySession.get(sessionId) ?? null,
      webContentsId,
      active
    );
    this.setActiveGuest(sessionId, selected);
    this.notifyGuestWaiters(sessionId, guest);
    return selected ?? guest;
  }

  selectGuest(sessionId: string, guest: WebContents): void {
    if (guest.isDestroyed() || this.sessionByGuest.get(guest) !== sessionId) return;
    this.activeBySession.set(sessionId, guest);
  }

  /** The page the agent's latest command drove, with the turn it ran in. It
   *  is independent of the pane's selected tab, which the user may move. */
  setAgentPage(sessionId: string, guest: WebContents, turn: number): void {
    this.agentPageBySession.set(sessionId, { guest, turn });
  }

  /** `paused`: the user picked a tab during this turn, so every window showing
   *  the session stops following until a later turn drives a page or the
   *  user asks to see the agent's page again. */
  agentPage(sessionId: string): { guest: WebContents; turn: number; paused: boolean } | null {
    const page = this.agentPageBySession.get(sessionId);
    if (page && !page.guest.isDestroyed() && this.sessionByGuest.get(page.guest) === sessionId) {
      return { ...page, paused: this.followPausedTurn.get(sessionId) === page.turn };
    }
    this.agentPageBySession.delete(sessionId);
    return null;
  }

  pauseAgentFollow(sessionId: string): void {
    const page = this.agentPage(sessionId);
    if (page) this.followPausedTurn.set(sessionId, page.turn);
  }

  resumeAgentFollow(sessionId: string): void {
    this.followPausedTurn.delete(sessionId);
  }

  /** The session no longer has an agent page (released, or its owner went away). */
  clearAgentPage(sessionId: string): void {
    this.agentPageBySession.delete(sessionId);
    this.followPausedTurn.delete(sessionId);
  }

  private forgetAgentPage(guest: WebContents): void {
    for (const [sessionId, page] of this.agentPageBySession) {
      if (page.guest === guest) this.agentPageBySession.delete(sessionId);
    }
  }

  private forgetOpener(guest: WebContents, sessionId: string): void {
    const pages = this.backgroundsBySession.get(sessionId);
    if (!pages) return;
    for (const page of pages.values()) {
      if (page.opener === guest) page.opener = undefined;
    }
  }

  private ownsGuest(sessionId: string, guest: WebContents): boolean {
    return (
      (this.sessionByGuest.get(guest) === sessionId && this.visibleOrder.includes(guest)) ||
      this.backgroundPageForGuest(sessionId, guest) !== undefined
    );
  }

  sessionIdForGuest(guest: WebContents): string | undefined {
    return this.sessionByGuest.get(guest);
  }

  guestForSession(sessionId: string, webContentsId: number): WebContents | null {
    return (
      this.visibleGuests(sessionId).find((guest) => guest.id === webContentsId) ??
      [...this.backgroundPages(sessionId).values()].find(
        (page) => !page.guest.isDestroyed() && page.guest.id === webContentsId
      )?.guest ??
      null
    );
  }

  currentGuest(sessionId: string): WebContents | null {
    const current = this.activeBySession.get(sessionId);
    if (current && !current.isDestroyed() && this.sessionByGuest.get(current) === sessionId) return current;
    // A popup that closed itself is destroyed before its window reports it.
    const opener = current ? this.liveOpener(sessionId, current) : null;
    if (opener) {
      this.activeBySession.set(sessionId, opener);
      return opener;
    }
    this.activeBySession.delete(sessionId);
    return null;
  }

  /** The live page of this session that opened `guest`, a popup, if any:
   *  closing the selected popup returns to it, as Chrome returns to the
   *  tab that opened a closing one. */
  private liveOpener(sessionId: string, guest: WebContents): WebContents | null {
    const page = this.backgroundPageForGuest(sessionId, guest);
    const opener = page?.opener;
    if (!page || !opener) return null;
    if (!opener.isDestroyed() && this.sessionByGuest.get(opener) === sessionId) return opener;
    page.opener = undefined;
    return null;
  }

  liveGuest(sessionId: string): WebContents | null {
    return this.currentGuest(sessionId) ?? this.visibleGuests(sessionId)[0] ?? null;
  }

  /** The page a pane shows for the session: its live page, else the most
   *  recently used background page (selected, so the pane keeps it) — a pane
   *  opened after the agent made its page shows that page, not a new blank. */
  paneGuest(sessionId: string): WebContents | null {
    const live = this.liveGuest(sessionId);
    if (live) return live;
    let best: BackgroundPage | undefined;
    for (const page of this.backgroundPages(sessionId).values()) {
      if (page.window.isDestroyed() || page.guest.isDestroyed()) continue;
      if (!best || page.lastUsedAt >= best.lastUsedAt) best = page;
    }
    if (!best) return null;
    this.selectGuest(sessionId, best.guest);
    return best.guest;
  }

  visibleGuests(sessionId?: string): WebContents[] {
    return this.visibleOrder.filter(
      (guest) => !guest.isDestroyed() && (sessionId === undefined || this.sessionByGuest.get(guest) === sessionId)
    );
  }

  waitForGuest(sessionId: string, resolve: GuestWaiter): () => void {
    const existing = this.liveGuest(sessionId);
    if (existing) {
      resolve(existing);
      return () => {};
    }
    const waiters = this.waitersBySession.get(sessionId) ?? new Set<GuestWaiter>();
    waiters.add(resolve);
    this.waitersBySession.set(sessionId, waiters);
    return () => {
      waiters.delete(resolve);
      if (!waiters.size && this.waitersBySession.get(sessionId) === waiters) {
        this.waitersBySession.delete(sessionId);
      }
    };
  }

  backgroundPages(sessionId: string): Map<string, BackgroundPage> {
    return this.backgroundsBySession.get(sessionId) ?? new Map();
  }

  /** The named support page a guest belongs to, so callers ask the owner of
   *  the tab graph instead of scanning it themselves. */
  backgroundPageForGuest(sessionId: string, guest: WebContents): BackgroundPage | undefined {
    for (const page of this.backgroundPages(sessionId).values()) {
      if (page.guest === guest) return page;
    }
    return undefined;
  }

  setBackgroundPage(sessionId: string, name: string, page: BackgroundPage): void {
    const pages = this.backgroundsBySession.get(sessionId) ?? new Map<string, BackgroundPage>();
    const previous = pages.get(name);
    pages.set(name, page);
    this.backgroundsBySession.set(sessionId, pages);
    this.sessionByGuest.set(page.guest, sessionId);
    if (previous && previous.guest !== page.guest) {
      if (previous.opener !== undefined) previous.opener = undefined;
      if (!this.ownsGuest(sessionId, previous.guest)) {
        this.forgetAgentPage(previous.guest);
        if (this.sessionByGuest.get(previous.guest) === sessionId) {
          this.sessionByGuest.delete(previous.guest);
        }
        this.forgetOpener(previous.guest, sessionId);
        if (this.activeBySession.get(sessionId) === previous.guest) {
          this.activeBySession.delete(sessionId);
        }
      }
    }
    const opener = page.opener;
    if (opener && opener !== page.guest && !opener.isDestroyed() && this.sessionByGuest.get(opener) === sessionId) {
      setWeakOpener(page, opener);
    } else if (opener !== undefined) {
      page.opener = undefined;
    }
  }

  deleteBackgroundPage(sessionId: string, name: string, page?: BackgroundPage): void {
    const pages = this.backgroundsBySession.get(sessionId);
    if (!pages) return;
    if (page && pages.get(name) !== page) return;
    const removed = pages.get(name);
    if (!removed) {
      if (!pages.size) this.backgroundsBySession.delete(sessionId);
      return;
    }
    const opener = this.liveOpener(sessionId, removed.guest);
    pages.delete(name);
    if (removed.opener !== undefined) removed.opener = undefined;
    this.forgetAgentPage(removed.guest);
    if (this.sessionByGuest.get(removed.guest) === sessionId) {
      this.sessionByGuest.delete(removed.guest);
    }
    this.forgetOpener(removed.guest, sessionId);
    if (this.activeBySession.get(sessionId) === removed.guest) {
      const fallback =
        opener ??
        this.visibleGuests(sessionId)[0] ??
        [...pages.values()].find((entry) => !entry.guest.isDestroyed())?.guest;
      this.setActiveGuest(sessionId, fallback);
    }
    if (!pages.size) this.backgroundsBySession.delete(sessionId);
    this.notifyIfLastPageGone(sessionId);
  }

  backgroundCount(): number {
    let count = 0;
    for (const pages of this.backgroundsBySession.values()) count += pages.size;
    return count;
  }

  /** Every session that currently owns a page. */
  sessionIds(): string[] {
    return [...new Set(this.sessionByGuest.values())];
  }

  allBackgroundEntries(): Array<[string, string, BackgroundPage]> {
    const entries: Array<[string, string, BackgroundPage]> = [];
    for (const [sessionId, pages] of this.backgroundsBySession) {
      for (const [name, page] of pages) entries.push([sessionId, name, page]);
    }
    return entries;
  }

  clearBackgroundPages(): void {
    for (const [sessionId, , page] of this.allBackgroundEntries()) {
      if (page.opener !== undefined) page.opener = undefined;
      this.forgetAgentPage(page.guest);
      if (this.sessionByGuest.get(page.guest) === sessionId) {
        this.sessionByGuest.delete(page.guest);
      }
      if (this.activeBySession.get(sessionId) === page.guest) {
        this.activeBySession.delete(sessionId);
      }
    }
    this.backgroundsBySession.clear();
  }

  private notifyGuestWaiters(sessionId: string, guest: WebContents): void {
    const waiters = this.waitersBySession.get(sessionId);
    if (!waiters) return;
    this.waitersBySession.delete(sessionId);
    for (const resolve of waiters) resolve(guest);
  }
}
