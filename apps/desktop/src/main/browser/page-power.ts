import type { WebContents } from 'electron';

import { guestClosing, guestTearingDown } from './guest-teardown';
import type { BrowserSessionRegistry } from './session-registry';
import { createPageSound } from './page-sound';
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
  | 'isLoading'
  | 'getURL'
  | 'setAudioMuted'
  | 'isAudioMuted'
  | 'isCurrentlyAudible'
> & {
  on(event: PowerEvent, listener: () => void): unknown;
  once(event: 'destroyed', listener: () => void): unknown;
  removeListener(event: PowerEvent, listener: () => void): unknown;
};

type PowerEvent =
  | 'did-navigate'
  | 'did-fail-load'
  | 'did-start-loading'
  | 'did-stop-loading'
  | 'media-started-playing'
  | 'media-paused'
  | 'audio-state-changed';

/** Electron's default for an offscreen page. */
const FULL_FRAME_RATE = 60;
/** A raised rate waits for the tick already due: that (67 ms) plus one full-rate frame (17 ms) fits render-checkpoint's 100 ms. */
const RESTING_FRAME_RATE = 15;
/** Keeps the pauses between an agent's commands at the full rate, so only the
 *  first use after a rest waits for that tick. */
export const FRAME_REST_DELAY_MS = 20_000;

/** Hiding or showing a page holds this process up for some milliseconds: a page
 *  rests once nothing has used it for this long, so commands close together, and
 *  the answer to the last one, wait for neither. */
export const PAGE_REST_DELAY_MS = 1_000;

/** `drawn`: runs and draws. `still`: runs, and draws nothing. `hidden`: a hidden
 *  tab, whose timers Chromium throttles. */
export type PageActivity = 'drawn' | 'still' | 'hidden';
const ACTIVITY: readonly PageActivity[] = ['hidden', 'still', 'drawn'];

export function createBrowserPagePower<T extends PowerGuest>(host: {
  isDisplayed(guest: T): boolean;
  isPainted?(guest: T): boolean;
  /** A person at this PC sees the page (a phone's view of it is not that). */
  isOnScreen?(guest: T): boolean;
  /** What throttling alone does not do of an activity. */
  setActivity?(guest: T, activity: PageActivity): void;
}) {
  const driving = new Map<T, number>();
  const holding = new Map<T, number>();
  const picturing = new Map<T, number>();
  const used = new WeakMap<T, boolean>();
  const activities = new WeakMap<T, PageActivity>();
  const settling = new WeakMap<T, ReturnType<typeof setTimeout>>();
  const painting = new WeakMap<T, boolean>();
  const resting = new WeakSet<T>();
  const restTimers = new WeakMap<T, ReturnType<typeof setTimeout>>();
  const stoppedAt = new WeakMap<T, number>();
  const drives = new WeakMap<T, number>();
  /** Pages an agent's command left loading, or opened: they run until they have loaded. */
  const finishing = new WeakSet<T>();
  /** Pages in a call, or that record: what they send may be drawn in them, and they may be silent for long. */
  const live = new Map<T, number>();
  /** Pages an agent, or a person at a phone, worked in last. */
  const others = new WeakSet<T>();
  const sound = createPageSound<T>((guest) => host.isOnScreen?.(guest) ?? host.isDisplayed(guest));

  const isDriven = (guest: T) => (driving.get(guest) ?? 0) > 0;
  const isActive = (guest: T) => host.isDisplayed(guest) || isDriven(guest) || holding.has(guest) || live.has(guest);
  /** What a page plays here counts as its use, and wakes nothing. */
  const isUsed = (guest: T) => isActive(guest) || (sound.allowed(guest) && sound.sounding(guest));
  const needsPaint = (guest: T) =>
    (host.isPainted ? host.isPainted(guest) : host.isDisplayed(guest)) ||
    isDriven(guest) ||
    picturing.has(guest) ||
    live.has(guest);
  function activityOf(guest: T): PageActivity {
    if (needsPaint(guest) || (finishing.has(guest) && guest.isLoading())) return 'drawn';
    return holding.has(guest) ? 'still' : 'hidden';
  }

  function stopSettling(guest: T): void {
    clearTimeout(settling.get(guest));
    settling.delete(guest);
  }

  function setActivity(guest: T, activity: PageActivity): void {
    stopSettling(guest);
    activities.set(guest, activity);
    guest.setBackgroundThrottling(activity === 'hidden');
    host.setActivity?.(guest, activity);
  }

  /** More is given at once, less after the delay. A new page runs as it is made. */
  function settleActivity(guest: T): void {
    const set = activities.get(guest);
    const wanted = activityOf(guest);
    if (set === wanted) {
      stopSettling(guest);
      return;
    }
    if (ACTIVITY.indexOf(wanted) > ACTIVITY.indexOf(set ?? 'hidden')) {
      setActivity(guest, wanted);
      return;
    }
    if (settling.has(guest)) return;
    const timer = setTimeout(() => {
      settling.delete(guest);
      if (guest.isDestroyed()) return;
      if (guest.isCrashed() || guestTearingDown(guest)) refresh(guest);
      else setActivity(guest, activityOf(guest));
    }, PAGE_REST_DELAY_MS);
    timer.unref();
    settling.set(guest, timer);
  }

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

  /** Bring the page's sound, throttling, drawing, frame rate and offscreen
   *  painting in line with whether anything displays, consumes pixels from, or
   *  drives it. Idempotent. */
  function refresh(guest: T): void {
    if (guest.isDestroyed()) return;
    const run = isActive(guest);
    const paint = needsPaint(guest);
    const inUse = isUsed(guest);
    if (used.get(guest) !== inUse) {
      used.set(guest, inUse);
      if (!inUse) stoppedAt.set(guest, Date.now());
    }
    if (run || paint) stopRest(guest);
    if (guestTearingDown(guest)) {
      // A page that survives its debugger's detach takes the change next turn.
      if (!guestClosing(guest)) setImmediate(() => refresh(guest));
      return;
    }
    const muted = !sound.allowed(guest);
    if (guest.isAudioMuted() !== muted) guest.setAudioMuted(muted);
    // A crashed page takes the change once its reload commits (see `track`).
    if (guest.isCrashed()) return;
    settleActivity(guest);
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
  function use(uses: Map<T, number>, guest: T, ended?: () => void): () => void {
    uses.set(guest, (uses.get(guest) ?? 0) + 1);
    refresh(guest);
    let released = false;
    return () => {
      if (released) return;
      released = true;
      const remaining = (uses.get(guest) ?? 1) - 1;
      if (remaining > 0) uses.set(guest, remaining);
      else {
        uses.delete(guest);
        ended?.();
      }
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
      const failed = () => refresh(guest);
      const committed = () => {
        sound.newDocument(guest);
        refresh(guest);
      };
      const loading = () => {
        if (finishing.has(guest)) refresh(guest);
      };
      const loaded = () => {
        if (!finishing.has(guest)) return;
        // A popup is blank before what is sent into it, as a form is, begins to load.
        const url = guest.getURL();
        if (url && url !== 'about:blank') finishing.delete(guest);
        refresh(guest);
      };
      const played = () => {
        sound.played(guest, 1);
        refresh(guest);
      };
      const paused = () => {
        sound.played(guest, -1);
        refresh(guest);
      };
      const audible = () => {
        sound.heard(guest);
        refresh(guest);
      };
      const listeners: Array<[PowerEvent, () => void]> = [
        ['did-navigate', committed],
        ['did-fail-load', failed],
        ['did-start-loading', loading],
        ['did-stop-loading', loaded],
        ['media-started-playing', played],
        ['media-paused', paused],
        ['audio-state-changed', audible],
      ];
      for (const [event, listener] of listeners) guest.on(event, listener);
      guest.once('destroyed', () => {
        stopRest(guest);
        stopSettling(guest);
        for (const [event, listener] of listeners) guest.removeListener(event, listener);
      });
    },
    /** An agent's page opens this one: it runs until it has loaded. */
    openedByAgent(guest: T): void {
      finishing.add(guest);
      others.add(guest);
    },
    /** A person at this PC acts in the page: what it plays is theirs, on screen
     *  or not. `opens`: they, or the agent's own request of the pane, load an address. */
    personActs(guest: T, opens = false): void {
      if (sound.take(guest, opens)) others.delete(guest);
      refresh(guest);
    },
    /** The tab was made for an address the agent asked the pane to open. */
    opensForAgent: (guest: T): void => sound.opensForAgent(guest),
    /** Someone who does not hear this PC (a person at a phone) acts in the page:
     *  only what the person here started goes on sounding. */
    othersAct(guest: T): void {
      others.add(guest);
      sound.leave(guest);
      refresh(guest);
    },
    /** All the page plays is the person's; a window it opens, and the page a restore makes of it, are too. */
    isPersons: (guest: T): boolean => sound.isPersons(guest),
    /** When the page was last displayed, driven, held, in a call or heard (`now` while it still is). */
    lastActiveAt(guest: T, now = Date.now()): number {
      return isUsed(guest) ? now : (stoppedAt.get(guest) ?? 0);
    },
    /** Run the page unthrottled until the returned release is called. */
    drive(guest: T): () => void {
      drives.set(guest, (drives.get(guest) ?? 0) + 1);
      others.add(guest);
      sound.leave(guest);
      finishing.delete(guest);
      return use(driving, guest, () => {
        if (!guest.isDestroyed() && guest.isLoading()) finishing.add(guest);
      });
    },
    /** The page is not to notice its rest: an agent, or a person at a phone, goes on in it. */
    restsUnnoticed: (guest: T): boolean => others.has(guest),
    /** A frame of the page is in a call, or records, until the returned release. */
    live: (guest: T): (() => void) => use(live, guest),
    /** How many commands have driven the page. */
    drives: (guest: T): number => drives.get(guest) ?? 0,
    /** Keep the page running, unthrottled and never idle, with nothing painted
     *  for it: one handed to the user, wherever its panel is. */
    hold: (guest: T): (() => void) => use(holding, guest),
    /** The page draws, whoever uses it, while a picture is taken of it. */
    picture: (guest: T): (() => void) => use(picturing, guest),
  };
}

/** Unload every idle session that holds nothing. Only host-side facts are
 *  read, so a hung renderer cannot hold the pass up. */
export function reclaimIdleUserSessions<T extends PowerGuest>(host: {
  sessions: BrowserSessionRegistry;
  power: Pick<ReturnType<typeof createBrowserPagePower<T>>, 'lastActiveAt'>;
  isBackgroundBusy(sessionId: string, name: string): boolean;
  /** The page of `sessionId` holds what a reload loses (host-state's `holdsUnfinishedWork`). */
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
    // Unloading loses the opener link, which a popup of the user's may still need.
    if (background.some(([, page]) => page.opener && !page.opener.isDestroyed() && (!page.byAgent || page.keepAlive)))
      continue;
    if (host.downloading(sessionId)) continue;
    const idleMs = sessions.turnLive(sessionId) ? BACKGROUND_PAGE_IDLE_MS : FINISHED_TURN_PAGE_IDLE_MS;
    if (
      pages.some(
        (guest) => host.holdsPage(guest, sessionId) || !backgroundPageIdle(power.lastActiveAt(guest, now), now, idleMs)
      )
    ) {
      continue;
    }
    host.unload(sessionId);
  }
}
