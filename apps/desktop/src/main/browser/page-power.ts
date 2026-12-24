import type { WebContents } from 'electron';

import { guestClosing, guestTearingDown } from './guest-teardown';
import type { BrowserSessionRegistry } from './session-registry';
import { BACKGROUND_PAGE_IDLE_MS, backgroundPageIdle, FINISHED_TURN_PAGE_IDLE_MS } from './tab-policy';

type PowerGuest = Pick<
  WebContents,
  | 'isDestroyed'
  | 'isCrashed'
  | 'isOffscreen'
  | 'setBackgroundThrottling'
  | 'startPainting'
  | 'stopPainting'
  | 'isPainting'
  | 'invalidate'
  | 'setFrameRate'
  | 'getFrameRate'
> & {
  on(event: 'did-navigate' | 'did-fail-load', listener: () => void): unknown;
  once(event: 'destroyed', listener: () => void): unknown;
  removeListener(event: 'did-navigate' | 'did-fail-load', listener: () => void): unknown;
};

/** Electron's default for an offscreen page. */
const FULL_FRAME_RATE = 60;
/** A raised rate waits for the tick already due: that (67 ms) plus one full-rate frame (17 ms) fits render-checkpoint's 100 ms. */
const RESTING_FRAME_RATE = 15;
/** Keeps the pauses between an agent's commands at the full rate, so only the
 *  first use after a rest waits for that tick. */
export const FRAME_REST_DELAY_MS = 20_000;

export function createBrowserPagePower<T extends PowerGuest>(host: {
  isDisplayed(guest: T): boolean;
  isPainted?(guest: T): boolean;
}) {
  const driving = new Map<T, number>();
  const holding = new Map<T, number>();
  const used = new WeakMap<T, boolean>();
  const running = new WeakMap<T, boolean>();
  const painting = new WeakMap<T, boolean>();
  const resting = new WeakSet<T>();
  const restTimers = new WeakMap<T, ReturnType<typeof setTimeout>>();
  const stoppedAt = new WeakMap<T, number>();
  const drives = new WeakMap<T, number>();

  const isDriven = (guest: T) => (driving.get(guest) ?? 0) > 0;
  const isActive = (guest: T) => host.isDisplayed(guest) || isDriven(guest) || holding.has(guest);
  const needsPaint = (guest: T) =>
    (host.isPainted ? host.isPainted(guest) : host.isDisplayed(guest)) || isDriven(guest);

  function stopRest(guest: T): void {
    clearTimeout(restTimers.get(guest));
    restTimers.delete(guest);
    resting.delete(guest);
  }

  function startRest(guest: T): void {
    if (resting.has(guest) || restTimers.has(guest)) return;
    const timer = setTimeout(() => {
      restTimers.delete(guest);
      resting.add(guest);
      refresh(guest);
    }, FRAME_REST_DELAY_MS);
    timer.unref();
    restTimers.set(guest, timer);
  }

  /** Bring the page's throttling, frame rate and offscreen painting in line
   *  with whether anything displays, consumes pixels from, or drives it.
   *  Idempotent. */
  function refresh(guest: T): void {
    if (guest.isDestroyed()) return;
    const run = isActive(guest);
    const paint = needsPaint(guest);
    if (used.get(guest) !== run) {
      used.set(guest, run);
      if (!run) stoppedAt.set(guest, Date.now());
    }
    if (run || paint) stopRest(guest);
    if (guestTearingDown(guest)) {
      // A page that survives its debugger's detach takes the change next turn.
      if (!guestClosing(guest)) setImmediate(() => refresh(guest));
      return;
    }
    // A crashed page takes the change once its reload commits (see `track`).
    if (guest.isCrashed()) return;
    if (running.get(guest) !== run) {
      running.set(guest, run);
      guest.setBackgroundThrottling(!run);
    }
    if (!guest.isOffscreen()) return;
    if (!run && !paint) startRest(guest);
    const rate = resting.has(guest) ? RESTING_FRAME_RATE : FULL_FRAME_RATE;
    if (guest.getFrameRate() !== rate) guest.setFrameRate(rate);
    if (painting.get(guest) === paint && guest.isPainting() === paint) return;
    painting.set(guest, paint);
    if (paint) {
      guest.startPainting();
      guest.invalidate();
    } else {
      guest.stopPainting();
    }
  }

  /** Count one use of the page in `uses` until the returned release is called. */
  function use(uses: Map<T, number>, guest: T): () => void {
    uses.set(guest, (uses.get(guest) ?? 0) + 1);
    refresh(guest);
    let released = false;
    return () => {
      if (released) return;
      released = true;
      const remaining = (uses.get(guest) ?? 1) - 1;
      if (remaining > 0) uses.set(guest, remaining);
      else uses.delete(guest);
      refresh(guest);
    };
  }

  return {
    refresh,
    isActive,
    /** Whether an agent command is driving the page, shown or not. */
    isDriven,
    /** A new page counts as used now; it settles once nothing uses it. */
    track(guest: T): void {
      if (guest.isDestroyed()) return;
      stoppedAt.set(guest, Date.now());
      refresh(guest);
      // Electron sets the rate and painting on the current document's view only:
      // a navigation already under way commits a view with the old ones. An
      // error page's commit is reported by `did-fail-load` alone.
      const committed = () => refresh(guest);
      guest.on('did-navigate', committed);
      guest.on('did-fail-load', committed);
      guest.once('destroyed', () => {
        stopRest(guest);
        guest.removeListener('did-navigate', committed);
        guest.removeListener('did-fail-load', committed);
      });
    },
    /** When the page was last displayed, driven or held (now while it still is). */
    lastActiveAt(guest: T): number {
      return isActive(guest) ? Date.now() : (stoppedAt.get(guest) ?? 0);
    },
    /** Run the page unthrottled until the returned release is called. */
    drive(guest: T): () => void {
      drives.set(guest, (drives.get(guest) ?? 0) + 1);
      return use(driving, guest);
    },
    /** How many commands have driven the page. */
    drives: (guest: T): number => drives.get(guest) ?? 0,
    /** Keep the page running, unthrottled and never idle, with nothing painted
     *  for it: one handed to the user, wherever its panel is. */
    hold: (guest: T): (() => void) => use(holding, guest),
  };
}

/** Unload every idle session that holds nothing. Only host-side facts are
 *  read, so a hung renderer cannot hold the pass up. */
export function reclaimIdleUserSessions<T extends PowerGuest>(host: {
  sessions: BrowserSessionRegistry;
  power: Pick<ReturnType<typeof createBrowserPagePower<T>>, 'isActive' | 'lastActiveAt'>;
  isBackgroundBusy(sessionId: string, name: string): boolean;
  /** The page of `sessionId` holds what a reload loses: unfinished work
   *  (host-state's `holdsUnfinishedWork`) or audible media. */
  holdsPage(guest: T, sessionId: string): boolean;
  /** The session has a download in progress. */
  downloading(sessionId: string): boolean;
  unload(sessionId: string): void;
  now?: number;
}): void {
  const { sessions, power, now = Date.now() } = host;
  for (const sessionId of sessions.sessionIds()) {
    const background = [...sessions.backgroundPages(sessionId)].filter(([, page]) => !page.guest.isDestroyed());
    const pages = [...sessions.visibleGuests(sessionId), ...background.map(([, page]) => page.guest)] as unknown as T[];
    if (!pages.length) continue;
    // A turn that ended moments ago is usually continued by the next message.
    const finishedAt = sessions.turnFinishedAt(sessionId);
    if (finishedAt !== undefined && !backgroundPageIdle(finishedAt, now, FINISHED_TURN_PAGE_IDLE_MS)) continue;
    if (background.some(([name]) => host.isBackgroundBusy(sessionId, name))) continue;
    if (background.some(([, page]) => page.opener && !page.opener.isDestroyed())) continue;
    if (host.downloading(sessionId)) continue;
    const idleMs = sessions.turnLive(sessionId) ? BACKGROUND_PAGE_IDLE_MS : FINISHED_TURN_PAGE_IDLE_MS;
    if (
      pages.some(
        (guest) =>
          power.isActive(guest) ||
          host.holdsPage(guest, sessionId) ||
          !backgroundPageIdle(power.lastActiveAt(guest), now, idleMs)
      )
    ) {
      continue;
    }
    host.unload(sessionId);
  }
}
