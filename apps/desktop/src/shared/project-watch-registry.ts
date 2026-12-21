/** What changed, as the carrier names it; null when it does not say. */
export type ChangedPaths = readonly string[] | null;

export interface ProjectWatchTarget {
  readonly path: string;
  readonly recursive: boolean;
  /** Tells every subscriber of this watch that something under it changed. */
  changed(paths?: ChangedPaths): void;
  /** Tells the registry that the backing watch is gone so a later ready or subscribe starts a fresh one. */
  lost(): void;
  /** True once the last subscriber has left: a start that is still under way must not leave anything behind. */
  released(): boolean;
}

export interface ProjectWatchRegistryOptions {
  /** The map key of a path (case-folded where the file system is). */
  keyOf(path: string): string;
  /** Starts the watch; settles once it is started. Resolves to its release; a failed start has nothing to release. */
  start(target: ProjectWatchTarget): Promise<(() => unknown) | void>;
  /** The last watch ended. */
  idle?(): void;
}

interface ListenerSlot {
  readonly listener: (paths: ChangedPaths) => void;
}

interface Entry {
  readonly path: string;
  readonly recursive: boolean;
  readonly listeners: Set<ListenerSlot>;
  started: Promise<(() => unknown) | void> | null;
  released: boolean;
}

export interface ProjectWatchRegistry {
  /** Returns the removal of this subscription. */
  subscribe(path: string, listener: (paths: ChangedPaths) => void, recursive?: boolean): () => void;
  /** A change reported by path (a carrier that names the watched path, not a watch id). */
  changed(path: string, recursive?: boolean): void;
  /** Starts every live entry that currently holds no backing watch. */
  restart(): void;
}

export function createProjectWatchRegistry({ keyOf, start, idle }: ProjectWatchRegistryOptions): ProjectWatchRegistry {
  const entries = new Map<string, Entry>();
  const entryKey = (path: string, recursive: boolean): string =>
    `${keyOf(path)}\0${recursive ? 'recursive' : 'direct'}`;
  const ensureStarted = (entry: Entry): void => {
    if (entry.started || entry.released) return;
    let attempt: Promise<(() => unknown) | void> | null = null;
    let isLost = false;
    let raw: Promise<(() => unknown) | void>;
    try {
      raw = start({
        path: entry.path,
        recursive: entry.recursive,
        changed: (paths = null) => {
          for (const each of [...entry.listeners]) each.listener(paths);
        },
        lost: () => {
          isLost = true;
          if (attempt && entry.started === attempt) entry.started = null;
        },
        released: () => entry.released,
      });
    } catch {
      return;
    }
    attempt = raw.then(
      (release) => {
        if ((!release || isLost) && !entry.released && entry.started === attempt) entry.started = null;
        return release;
      },
      () => {
        if (entry.started === attempt) entry.started = null;
        return undefined;
      }
    );
    entry.started = attempt;
  };
  return {
    subscribe(path, listener, recursive = true) {
      const key = entryKey(path, recursive);
      let entry = entries.get(key);
      if (!entry) {
        entry = { path, recursive, listeners: new Set(), started: null, released: false };
        entries.set(key, entry);
      }
      const slot: ListenerSlot = { listener };
      entry.listeners.add(slot);
      ensureStarted(entry);
      const owned = entry;
      let active = true;
      return () => {
        if (!active) return;
        active = false;
        owned.listeners.delete(slot);
        if (owned.listeners.size > 0) return;
        if (entries.get(key) === owned) entries.delete(key);
        owned.released = true;
        const pending = owned.started;
        owned.started = null;
        if (pending) void pending.then((release) => release?.()).catch(() => undefined);
        if (entries.size === 0) idle?.();
      };
    },
    changed(path, recursive = true) {
      const entry = entries.get(entryKey(path, recursive));
      if (entry) for (const each of [...entry.listeners]) each.listener(null);
    },
    restart() {
      for (const entry of [...entries.values()]) ensureStarted(entry);
    },
  };
}
