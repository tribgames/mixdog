// A per-key cache of host reads that a list paints from in its first frame
// and revalidates behind: a warm-up (prefetch) and the mounted list share one
// read in flight, and an older answer never replaces a newer one.

import { registerIdleReclaim } from './idle-reclaim';

/** Keys one cache keeps that nobody subscribes to (warm-ups), least recently used going first. */
export const KEYED_READ_UNSUBSCRIBED_LIMIT = 64;

const reclaimable = new Set<WeakRef<{ reclaim(): void }>>();
registerIdleReclaim(() => {
  for (const ref of [...reclaimable]) {
    const cache = ref.deref();
    if (cache) cache.reclaim();
    else reclaimable.delete(ref);
  }
});

type Entry<T> = {
  value: T | undefined;
  /** The read in flight, shared by everyone who asks meanwhile. */
  read: Promise<T> | null;
  /** A change was announced mid-read: the one read that follows it. */
  again: Promise<T> | null;
  /** Order of the newest read start or write: an answer older than the
   *  newest value applied is dropped. */
  applied: number;
  /** The last subscriber left: the entry goes once no read is in flight, so a
   *  key nobody shows (a deleted bot) is not kept for the renderer's lifetime. */
  released: boolean;
};

export interface KeyedReadCache<T> {
  /** The newest value read or written for `key`. */
  peek(key: string): T | undefined;
  subscribe(key: string, listener: () => void): () => void;
  /** Reads `key` (a warm-up, a list activating): a read in flight is shared,
   *  so a prefetch followed by the list's mount reads once. */
  load(key: string, reader: () => Promise<T>): Promise<T>;
  /** Reads `key` after a change: a read in flight began before it, so one
   *  more follows that one; the returned promise is that newer read. */
  refresh(key: string, reader: () => Promise<T>): Promise<T>;
  /** A value the host answered a write with: newer than every read begun before. */
  write(key: string, value: T): void;
  /** Drops every key nobody subscribes to and no read holds. */
  reclaim(): void;
}

export function createKeyedReadCache<T>(options?: { reclaimOnIdle?: boolean }): KeyedReadCache<T> {
  const entries = new Map<string, Entry<T>>();
  const listeners = new Map<string, Set<() => void>>();
  let order = 0;
  const entry = (key: string): Entry<T> => {
    let found = entries.get(key);
    if (found) entries.delete(key);
    else found = { value: undefined, read: null, again: null, applied: 0, released: false };
    entries.set(key, found);
    return found;
  };
  const dropIfReleased = (key: string, current: Entry<T>) => {
    if (current.released && !current.read && !current.again && entries.get(key) === current) entries.delete(key);
  };
  const unheld = (key: string, current: Entry<T>) => !listeners.has(key) && !current.read && !current.again;
  const trim = () => {
    let excess = -KEYED_READ_UNSUBSCRIBED_LIMIT;
    for (const key of entries.keys()) if (!listeners.has(key)) excess += 1;
    for (const [key, current] of entries) {
      if (excess <= 0) return;
      if (!unheld(key, current)) continue;
      entries.delete(key);
      excess -= 1;
    }
  };
  const apply = (key: string, value: T, at: number) => {
    const current = entry(key);
    if (at < current.applied) return;
    current.applied = at;
    current.value = value;
    for (const listener of [...(listeners.get(key) ?? [])]) listener();
  };
  const start = (key: string, reader: () => Promise<T>): Promise<T> => {
    const current = entry(key);
    const at = ++order;
    const read = reader()
      .then((value) => {
        apply(key, value, at);
        return value;
      })
      .finally(() => {
        if (current.read === read) current.read = null;
        dropIfReleased(key, current);
        trim();
      });
    current.read = read;
    // Every caller handles its own rejection; the shared promise must not
    // also surface as unhandled.
    read.catch(() => undefined);
    return read;
  };
  const load = (key: string, reader: () => Promise<T>) => entry(key).read ?? start(key, reader);
  const refresh = (key: string, reader: () => Promise<T>): Promise<T> => {
    const current = entry(key);
    if (!current.read) return start(key, reader);
    if (!current.again) {
      const follow = () => {
        current.again = null;
        return start(key, reader);
      };
      const again = current.read.then(follow, follow);
      again.catch(() => undefined);
      current.again = again;
    }
    return current.again;
  };
  const cache: KeyedReadCache<T> = {
    peek: (key) => entries.get(key)?.value,
    subscribe(key, listener) {
      let set = listeners.get(key);
      if (!set) {
        set = new Set();
        listeners.set(key, set);
      }
      set.add(listener);
      const subscribed = entries.get(key);
      if (subscribed) subscribed.released = false;
      return () => {
        set.delete(listener);
        if (set.size > 0) return;
        listeners.delete(key);
        const current = entries.get(key);
        if (!current) return;
        current.released = true;
        dropIfReleased(key, current);
      };
    },
    load,
    refresh,
    write(key, value) {
      apply(key, value, ++order);
      trim();
    },
    reclaim() {
      for (const [key, current] of entries) if (unheld(key, current)) entries.delete(key);
    },
  };
  if (options?.reclaimOnIdle !== false) reclaimable.add(new WeakRef(cache));
  return cache;
}
