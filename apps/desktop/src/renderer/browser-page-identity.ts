import { useCallback, useSyncExternalStore } from 'react';
import type { DesktopBrowserPageIdentity } from '../shared/contract';
import { subscribeRemoteReturn } from './remote-connection-state';

const ENTRY_LIMIT = 300;

interface Entry {
  identity: DesktopBrowserPageIdentity | null;
  listeners: Set<() => void>;
  requested: boolean;
  generation: number;
  /** A page card shows this address: a missing thumbnail may be previewed. */
  preview: boolean;
}

const entries = new Map<string, Entry>();
/** The entries something on screen listens to. */
const watched = new Set<Entry>();
let unsubscribeChanges: (() => void) | null = null;
let unsubscribeReturn: (() => void) | null = null;

function originOf(url: string): string | null {
  try {
    const parsed = new URL(url);
    return parsed.protocol === 'http:' || parsed.protocol === 'https:' ? parsed.origin : null;
  } catch {
    return null;
  }
}

function request(url: string, entry: Entry): void {
  const read = typeof window === 'undefined' ? undefined : window.mixdogDesktop?.browserPageIdentity;
  if (!read) return;
  entry.requested = true;
  const generation = ++entry.generation;
  read(url, entry.preview ? { preview: true } : undefined).then(
    (identity) => {
      if (generation !== entry.generation) return;
      entry.identity = identity ?? null;
      for (const listener of entry.listeners) listener();
    },
    () => {
      if (generation === entry.generation) entry.requested = false;
    }
  );
}

function watchChanges(): void {
  if (unsubscribeChanges || typeof window === 'undefined') return;
  const subscribe = window.mixdogDesktop?.onBrowserPageIdentityChanged;
  if (!subscribe) return;
  unsubscribeChanges = subscribe((origin) => {
    for (const [url, entry] of entries) {
      if (originOf(url) !== origin) continue;
      if (entry.listeners.size) request(url, entry);
      else entry.requested = false;
    }
  });
}

/** On a paired device a read is lost with the link, and before the first connection there is nothing to ask: both are asked once
 *  the PC can be reached. Held only while something listens: what missed a return is asked by its next listener. */
function watchReturn(): void {
  unsubscribeReturn ??= subscribeRemoteReturn(() => {
    watchChanges();
    for (const [url, entry] of entries) if (!entry.requested && entry.listeners.size) request(url, entry);
  });
}

function stopWatchingReturn(): void {
  unsubscribeReturn?.();
  unsubscribeReturn = null;
}

function entryFor(url: string): Entry {
  let entry = entries.get(url);
  if (!entry) {
    entry = { identity: null, listeners: new Set(), requested: false, generation: 0, preview: false };
    entries.set(url, entry);
    for (const [key, old] of entries) {
      if (entries.size <= ENTRY_LIMIT) break;
      if (!old.listeners.size) entries.delete(key);
    }
  }
  return entry;
}

function subscribe(url: string, listener: () => void, preview: boolean): () => void {
  if (!url) return () => undefined;
  const entry = entryFor(url);
  entry.listeners.add(listener);
  watched.add(entry);
  watchChanges();
  watchReturn();
  if (preview && !entry.preview) {
    entry.preview = true;
    entry.requested = false;
  }
  if (!entry.requested) request(url, entry);
  return () => {
    entry.listeners.delete(listener);
    if (entry.listeners.size) return;
    watched.delete(entry);
    if (!watched.size) stopWatchingReturn();
  };
}

/** What the in-app browser recorded for `url`; null until (and unless) known.
 *  `preview` (page cards only): a page without a screenshot gets its own
 *  link-preview image, which arrives later as a change; only this PC's own
 *  window may ask for one. */
export function useBrowserPageIdentity(
  url: string | undefined,
  options: { preview?: boolean } = {}
): DesktopBrowserPageIdentity | null {
  const key = url && originOf(url) ? url : '';
  const preview = options.preview === true;
  const watch = useCallback((listener: () => void) => subscribe(key, listener, preview), [key, preview]);
  const snapshot = () => (key ? (entries.get(key)?.identity ?? null) : null);
  return useSyncExternalStore(watch, snapshot, snapshot);
}

/** The icon of `url`'s site, when the in-app browser has shown that site. */
export function useBrowserSiteFavicon(url: string | undefined): string | undefined {
  const origin = url ? originOf(url) : null;
  return useBrowserPageIdentity(origin ? `${origin}/` : undefined)?.favicon;
}

/** Test seam: forget every cached answer and the change subscription. */
export function resetBrowserPageIdentityCache(): void {
  unsubscribeChanges?.();
  unsubscribeChanges = null;
  stopWatchingReturn();
  watched.clear();
  entries.clear();
}
