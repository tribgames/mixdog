// The getting-started guide's welcome card (and the tour it starts) is a
// modal over the whole window. The news of an update (use-release-banner.ts)
// wait until the guide has released it.
import { useSyncExternalStore } from 'react';

/** The guide's local copy (StarterGuide keeps it; the config file is the durable one). */
export const STARTER_GUIDE_STORAGE_KEY = 'mixdog.desktop.starter-guide.v1';

/** Asks for the whole tour from its first stop, also after the guide was closed or finished. */
export const START_STARTER_TOUR_EVENT = 'mixdog:start-starter-tour';

/** The local copy says the guide was closed for good: its chunk need not load. */
export function starterGuideRetiredLocally(): boolean {
  try {
    return JSON.parse(window.localStorage.getItem(STARTER_GUIDE_STORAGE_KEY) || '{}')?.closed === true;
  } catch {
    return false;
  }
}

let blocking = false;
const listeners = new Set<() => void>();
const goneListeners = new Set<() => void>();

const listen = (to: Set<() => void>) => (listener: () => void) => {
  to.add(listener);
  return () => {
    to.delete(listener);
  };
};
const subscribe = listen(listeners);

/** Calls `listener` the moment the guide goes away: dismissed, or a tour or the last step ended with nothing after it. One
 *  that is postponed comes back. */
export const subscribeStarterGuideGone = listen(goneListeners);

export function announceStarterGuideGone(): void {
  for (const listener of goneListeners) listener();
}

/** Published by StarterGuide: true while its welcome is unanswered or a tour runs. */
export function setStarterGuideBlocking(value: boolean): void {
  if (blocking === value) return;
  blocking = value;
  for (const listener of listeners) listener();
}

export function useStarterGuideBlocking(): boolean {
  return useSyncExternalStore(
    subscribe,
    () => blocking,
    () => false
  );
}
