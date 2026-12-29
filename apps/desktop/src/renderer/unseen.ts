import { type RefObject, useContext, useEffect, useRef, useState, useSyncExternalStore } from 'react';

import { IDLE_RELEASE_MS } from '../main/browser/tab-policy';
import { useMainPanelCovered } from './expanded-surface-flag';
import { PaneDockExpandContext } from './pane-dock-chrome';
import { DockOpenContext, useSurfaceActive } from './surface-activity';
import { EntryOnScreenContext } from './use-session-entry-trace';

/** How long a viewer nobody sees is kept before it is let go: it runs no code of a page, which has only UNSEEN_PAGE_MS. */
export const UNSEEN_VIEWER_MS = IDLE_RELEASE_MS;

export const windowSeen = (): boolean => typeof document === 'undefined' || document.visibilityState !== 'hidden';

function subscribeWindowSeen(listener: () => void): () => void {
  document.addEventListener('visibilitychange', listener);
  return () => document.removeEventListener('visibilitychange', listener);
}

/** Whether anything of this window (or this phone's page) can be seen. Its keyboard focus says nothing of that. */
export function useWindowSeen(): boolean {
  return useSyncExternalStore(subscribeWindowSeen, windowSeen, () => true);
}

/** Whether what lies open here is what its window shows at this place: it is the one `shown` in its panel, the panel is open
 *  and under nothing, and its conversation is the one on screen. */
export function useInFront(shown = true): boolean {
  const here = useSurfaceActive();
  const cellShown = useContext(EntryOnScreenContext);
  const open = useContext(DockOpenContext) ?? true;
  const ownDockExpanded = useContext(PaneDockExpandContext)?.expanded === true;
  const covered = useMainPanelCovered() && !ownDockExpanded;
  return shown && here && cellShown && open && !covered;
}

type Area = RefObject<Element | null>;
const NO_AREA: Area = { current: null };

/** Page frames that said they have a player in picture-in-picture (visualize-sound.ts). */
const watchedFrames = new Set<Element>();
const watchListeners = new Set<() => void>();

export function noteWatchedFrame(frame: Element, watched: boolean): void {
  if (watchedFrames.has(frame) === watched) return;
  if (watched) watchedFrames.add(frame);
  else watchedFrames.delete(frame);
  for (const listener of [...watchListeners]) listener();
}

/** Whether something of `area` is watched away from its place: in picture-in-picture, a window of its own that stays when
 *  this one goes, or filling the screen. */
export function watchedIn(area: Element | null): boolean {
  if (!area) return false;
  for (const frame of watchedFrames) if (!frame.isConnected) watchedFrames.delete(frame);
  const full = windowSeen() ? document.fullscreenElement : null;
  return [document.pictureInPictureElement, full, ...watchedFrames].some((one) => one && area.contains(one));
}

const WATCH_EVENTS = ['enterpictureinpicture', 'leavepictureinpicture', 'fullscreenchange', 'visibilitychange'];
function subscribeWatched(listener: () => void): () => void {
  watchListeners.add(listener);
  for (const event of WATCH_EVENTS) document.addEventListener(event, listener);
  return () => {
    watchListeners.delete(listener);
    for (const event of WATCH_EVENTS) document.removeEventListener(event, listener);
  };
}

export function useWatched(area: Area): boolean {
  return useSyncExternalStore(
    subscribeWatched,
    () => watchedIn(area.current),
    () => false
  );
}

/** Whether the person can see it: it is in front, and the window can be seen; or he watches something of its `area` away
 *  from there. */
export function useSeen(shown = true, area = NO_AREA): boolean {
  const inFront = useInFront(shown);
  const watched = useWatched(area);
  return (useWindowSeen() && inFront) || watched;
}

/** Whether a viewer that gives everything back is there: while it is `seen`, and for `after` once it is not. */
export function useUnseenKept(seen: boolean, after: number): boolean {
  const [letGo, setLetGo] = useState(false);
  if (seen && letGo) setLetGo(false);
  useUnseenRelease({ seen, after, held: () => false, release: () => setLetGo(true) });
  return seen || !letGo;
}

/** Whether what costs only memory, a player's source or an editor's view, is there: while it is in front. A window out of
 *  sight for a moment (a phone's share sheet, file picker or call) finds it as it was, and one that stays away lets it go.
 *  What is watched of its `area` stays all the same. */
export function useViewKept(shown = true, area = NO_AREA): boolean {
  const inFront = useInFront(shown);
  const watched = useWatched(area);
  return (useUnseenKept(useWindowSeen() || watched, UNSEEN_VIEWER_MS) && inFront) || watched;
}

/** Lets go of something once it was not `seen` for `after`. What `held()` says cannot be given back stays, and is asked for
 *  again after as long, unless `once`: nothing tells the end of it. */
export function useUnseenRelease({
  seen,
  after,
  held,
  once = false,
  release,
}: {
  seen: boolean;
  after: number;
  held(): boolean | Promise<boolean>;
  /** What holds it does not end unseen. */
  once?: boolean;
  release(): void;
}): void {
  const latest = useRef({ held, release });
  latest.current = { held, release };
  useEffect(() => {
    if (seen) return undefined;
    let timer: ReturnType<typeof setTimeout>;
    let ended = false;
    const decide = (holds: boolean) => {
      if (ended) return;
      if (holds) {
        if (!once) wait();
      } else latest.current.release();
    };
    const wait = () => {
      timer = setTimeout(() => {
        const holds = latest.current.held();
        if (typeof holds === 'boolean') decide(holds);
        else void holds.then(decide, () => decide(true));
      }, after);
    };
    wait();
    return () => {
      ended = true;
      clearTimeout(timer);
    };
  }, [seen, after, once]);
}
