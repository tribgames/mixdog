import { useSyncExternalStore } from 'react';
import type { DesktopApi } from '../shared/contract';
import { isRemoteLinkAway, subscribeRemoteLink } from './remote-connection-state';

type Bridge = Partial<DesktopApi>;
const bridge = (): Bridge | undefined => (window as { mixdogDesktop?: Bridge }).mixdogDesktop;

export interface SharedChoice<T extends string> {
  /** Where the choice heard last is kept, so it is drawn as chosen before the core has answered. */
  heardKey: string;
  fallback: T;
  known: (value: unknown) => value is T;
  reader: (api: Bridge) => (() => Promise<T>) | undefined;
  writer: (api: Bridge) => ((next: T) => Promise<T>) | undefined;
}

/** One choice the core keeps for the PC and all that show its conversations. */
export function createSharedChoiceStore<T extends string>({
  heardKey,
  fallback,
  known,
  reader,
  writer,
}: SharedChoice<T>) {
  function heardLast(): T {
    try {
      const heard = window.localStorage.getItem(heardKey);
      return known(heard) ? heard : fallback;
    } catch {
      return fallback;
    }
  }

  let choice: T | undefined;
  /** What the core is known to hold, whatever is shown while a choice is being saved. */
  let kept: T | undefined;
  let read = 0;
  let source: { api: Bridge | undefined; release: () => void } | undefined;
  const listeners = new Set<() => void>();

  const get = (): T => {
    choice ??= heardLast();
    return choice;
  };

  function hear(next: T): void {
    try {
      window.localStorage.setItem(heardKey, next);
    } catch {
      // Not kept, the next start draws the default until the core answers.
    }
    if (get() === next) return;
    choice = next;
    for (const listener of [...listeners]) listener();
  }

  function refresh(): void {
    read += 1;
    const mine = read;
    const api = source?.api;
    if (!api) return;
    reader(api)
      ?.call(api)
      .then(
        (next) => {
          if (!known(next)) return;
          kept = next;
          if (mine === read) hear(next);
        },
        () => undefined
      );
  }

  function listen(): void {
    const api = bridge();
    if (source?.api === api && source) return;
    source?.release();
    const unsubscribe = api?.subscribeSettingsChanged?.(({ scope }) => {
      if (scope === 'desktop') refresh();
    });
    // A change made while the phone was away was told to no one here.
    const unlink = subscribeRemoteLink(() => {
      if (!isRemoteLinkAway()) refresh();
    });
    source = {
      api,
      release: () => {
        unsubscribe?.();
        unlink();
      },
    };
    refresh();
  }

  function subscribe(listener: () => void): () => void {
    listeners.add(listener);
    listen();
    return () => {
      listeners.delete(listener);
    };
  }

  return {
    get,
    use: (): T => useSyncExternalStore(subscribe, get, get),
    writable(): boolean {
      const api = bridge();
      return Boolean(api && writer(api));
    },
    /** Shown at once, and as the core stored it once it has; refused, the choice the core holds stands again. */
    async save(next: T): Promise<void> {
      const api = bridge();
      const write = api && writer(api);
      if (!write) throw new Error('The setting cannot be saved here.');
      kept ??= get();
      read += 1;
      const mine = read;
      hear(next);
      try {
        const stored = await write.call(api, next);
        kept = stored;
        if (mine === read) hear(stored);
      } catch (error) {
        if (mine === read) hear(kept);
        throw error;
      }
    },
  };
}
