import type { WebContents } from 'electron';

import type { BrowserSessionRegistry } from './session-registry';
import {
  BACKGROUND_PAGE_IDLE_MS,
  type BackgroundPageFacts,
  backgroundPageIdle,
  FINISHED_TURN_PAGE_IDLE_MS,
  planBackgroundAdmission,
} from './tab-policy';
import type { BackgroundPage } from './tabs-contract';

interface BackgroundReclaimHost {
  sessions: Pick<BrowserSessionRegistry, 'allBackgroundEntries' | 'currentGuest' | 'turnFinishedAt' | 'turnLive'>;
  isBackgroundBusy(sessionId: string, name: string): boolean;
  /** What only the live document has: a person's edits, a pending dialog or
   *  file chooser, a secret typed for a sign-in, an open hand-over to the user,
   *  the agent's edits while the session's turn is live (see host-state). */
  holdsUnfinishedWork(sessionId: string, guest: WebContents): boolean;
  /** A window shows the page, though another one has the session's selected page. */
  isShown?(guest: WebContents): boolean;
  /** When the page was last displayed, driven, held, in a call or heard; `now` while it still is (page-power). */
  lastActiveAt?(guest: WebContents, now: number): number;
  close(sessionId: string, name: string, entry: BackgroundPage): void;
  now?: () => number;
}

export function createBackgroundReclaimer(host: BackgroundReclaimHost) {
  const { sessions } = host;
  const clock = host.now ?? Date.now;

  /** Why a page may not be taken for any automatic reclaim; '' when it may. */
  function pinned(sessionId: string, name: string, entry: BackgroundPage, now: number): string {
    if (entry.kind !== 'agent' && !entry.byAgent) return 'opened by the user';
    if (entry.keepAlive) return 'kept for the user';
    if (sessions.currentGuest(sessionId) === entry.guest || host.isShown?.(entry.guest)) return 'shown to the user';
    if (host.lastActiveAt?.(entry.guest, now) === now) return 'in a call or in use';
    if (host.isBackgroundBusy(sessionId, name)) return 'command running';
    if (host.holdsUnfinishedWork(sessionId, entry.guest)) return 'sign-in or input in progress';
    return '';
  }

  function evictionBlocker(sessionId: string, name: string, entry: BackgroundPage, now: number): string {
    const pin = pinned(sessionId, name, entry, now);
    if (pin) return pin;
    return sessions.turnLive(sessionId) ? 'turn in progress' : '';
  }

  /** Close every page that is due. */
  function sweep(now = clock()): void {
    for (const [sessionId, name, entry] of sessions.allBackgroundEntries()) {
      if (entry.window.isDestroyed()) {
        host.close(sessionId, name, entry);
        continue;
      }
      if (pinned(sessionId, name, entry, now)) continue;
      // Idle counts from the end of a call or a sound too, as when a whole session is unloaded.
      const idleMs = sessions.turnLive(sessionId) ? BACKGROUND_PAGE_IDLE_MS : FINISHED_TURN_PAGE_IDLE_MS;
      if (host.lastActiveAt && !backgroundPageIdle(host.lastActiveAt(entry.guest, now), now, idleMs)) continue;
      const finishedAt = sessions.turnFinishedAt(sessionId);
      const due =
        (finishedAt !== undefined && backgroundPageIdle(finishedAt, now, FINISHED_TURN_PAGE_IDLE_MS)) ||
        backgroundPageIdle(entry.lastUsedAt, now, BACKGROUND_PAGE_IDLE_MS);
      if (due) host.close(sessionId, name, entry);
    }
  }

  /** Make room for `adding` pages of `sessionId`, or throw why not. */
  function admit(sessionId: string, adding = 1, now = clock()): void {
    sweep(now);
    const pages: BackgroundPageFacts[] = [];
    const entries = new Map<string, [string, string, BackgroundPage]>();
    for (const item of sessions.allBackgroundEntries()) {
      const [owner, name, entry] = item;
      if (entry.window.isDestroyed()) continue;
      pages.push({
        sessionId: owner,
        name,
        lastUsedAt: entry.lastUsedAt,
        blocker: evictionBlocker(owner, name, entry, now),
      });
      entries.set(`${owner}\0${name}`, item);
    }
    for (const { sessionId: owner, name } of planBackgroundAdmission({ sessionId, adding, pages, now })) {
      const [, , entry] = entries.get(`${owner}\0${name}`)!;
      host.close(owner, name, entry);
    }
  }

  return { sweep, admit };
}
