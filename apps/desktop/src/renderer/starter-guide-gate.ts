// The getting-started guide's welcome card (and the tour it starts) is a
// modal over the whole window. Anything else that must be seen on top of
// the window — the What's new notice — waits until the guide has released it.
import { useSyncExternalStore } from 'react';

/** The guide's local copy (StarterGuide keeps it; the config file is the durable one). */
export const STARTER_GUIDE_STORAGE_KEY = 'mixdog.desktop.starter-guide.v1';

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

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
};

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
