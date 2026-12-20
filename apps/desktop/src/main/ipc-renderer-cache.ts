import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';

import type { BrowserWindow, IpcMainEvent } from 'electron';

import { writeFileAtomicAsync, writeFileAtomicSync } from '../../../../src/runtime/shared/atomic-file.mjs';
import { DESKTOP_IPC } from '../shared/contract-ipc';
import { isRendererCacheName, type RendererCacheName } from '../shared/renderer-cache';
import type { DesktopIpcMain } from './ipc';

export interface RendererCache {
  /** The file's text, or null when missing. */
  read(): string | null;
  /** Coalesces updates into at most one asynchronous write per interval, retaining nothing once written. */
  write(text: string): void;
  /** Synchronously flushes any dirty write on shutdown. */
  save(): void;
  /** Starts any write still waiting for its interval and resolves once queued background writes finish. */
  flush(): Promise<void>;
}

export type RendererCaches = Record<RendererCacheName, RendererCache>;

export interface RendererCacheIo {
  writeAsync?: typeof writeFileAtomicAsync;
  writeSync?: typeof writeFileAtomicSync;
  intervalMs?: number;
}

const ASYNC_WRITE_BACKOFFS = [15, 40];
const SYNC_SAVE_BACKOFFS = [15, 40, 100];
/** A streaming cache reaches the disk at most this often; a crash loses no more than this much of it. */
const WRITE_INTERVAL_MS = 5_000;

export function createRendererCache(
  filePath: string,
  onFailure: (stage: 'read' | 'write', error: unknown) => void,
  io?: RendererCacheIo
): RendererCache {
  const writeAsync = io?.writeAsync ?? writeFileAtomicAsync;
  const writeSync = io?.writeSync ?? writeFileAtomicSync;
  let generation = 0;
  // The digest of the newest text queued or on disk, so identical bytes are never rewritten without holding the text.
  let latestDigest: string | null = null;
  // The digest of what the disk holds, so a queued change that returns to it is dropped instead of written.
  let diskDigest: string | null = null;
  const digestOf = (text: string): string => createHash('sha256').update(text).digest('hex');
  let pending: { gen: number; text: string; digest: string } | null = null;
  let inFlight: { gen: number; text: string; digest: string } | null = null;
  // Set when a synchronous save() commits a newer generation while an older async write is still
  // in flight: once the older async write settles, drain() re-persists this text so a late rename
  // cannot leave stale data on disk.
  let reconcile: { gen: number; text: string; digest: string } | null = null;
  let savedGen = 0;
  let drainPromise: Promise<void> | null = null;
  let intervalTimer: ReturnType<typeof setTimeout> | null = null;
  const intervalMs = io?.intervalMs ?? WRITE_INTERVAL_MS;
  const pendingDue = (): boolean => pending !== null && intervalTimer === null;

  const scheduleDrain = (): void => {
    if (drainPromise) return;
    drainPromise = Promise.resolve()
      .then(drain)
      .finally(() => {
        drainPromise = null;
        if (pendingDue() || reconcile !== null) scheduleDrain();
      });
  };

  const stopInterval = (): void => {
    if (intervalTimer === null) return;
    clearTimeout(intervalTimer);
    intervalTimer = null;
  };

  async function drain(): Promise<void> {
    while (pendingDue() || reconcile !== null) {
      const current = pendingDue() ? pending : reconcile;
      if (!current) break;
      if (current === pending) pending = null;
      reconcile = null;
      inFlight = current;
      try {
        await writeAsync(filePath, current.text, { backoffs: ASYNC_WRITE_BACKOFFS });
        diskDigest = current.digest;
      } catch (error) {
        diskDigest = null;
        if (savedGen < current.gen && generation === current.gen) {
          latestDigest = null;
          onFailure('write', error);
        }
      } finally {
        if (inFlight === current) inFlight = null;
      }
    }
  }

  return {
    read() {
      if (pending !== null) return pending.text;
      if (reconcile !== null) return reconcile.text;
      if (inFlight !== null) return inFlight.text;
      try {
        const text = readFileSync(filePath, 'utf8');
        latestDigest = digestOf(text);
        diskDigest = latestDigest;
        return text;
      } catch (error) {
        latestDigest = null;
        diskDigest = null;
        if ((error as NodeJS.ErrnoException).code !== 'ENOENT') onFailure('read', error);
        return null;
      }
    },
    write(text) {
      const digest = digestOf(text);
      if (digest === latestDigest) return;
      latestDigest = digest;
      generation += 1;
      if (digest === diskDigest && inFlight === null && reconcile === null) {
        pending = null;
        stopInterval();
        return;
      }
      pending = { gen: generation, text, digest };
      reconcile = null;
      if (intervalTimer !== null) return;
      intervalTimer = setTimeout(() => {
        intervalTimer = null;
        scheduleDrain();
      }, intervalMs);
      intervalTimer.unref?.();
    },
    save() {
      stopInterval();
      const dirty = pending ?? reconcile ?? inFlight;
      pending = null;
      reconcile = null;
      if (dirty === null) return;
      try {
        writeSync(filePath, dirty.text, { backoffs: SYNC_SAVE_BACKOFFS });
        diskDigest = dirty.digest;
        savedGen = Math.max(savedGen, dirty.gen);
        if (inFlight !== null && inFlight.gen < dirty.gen) {
          reconcile = dirty;
          scheduleDrain();
        }
      } catch (error) {
        latestDigest = null;
        diskDigest = null;
        onFailure('write', error);
      }
    },
    flush() {
      if (intervalTimer !== null) {
        stopInterval();
        scheduleDrain();
      }
      return drainPromise ?? Promise.resolve();
    },
  };
}

/** Serves the window's caches to its page. A hidden window's pending writes go to disk at once; the returned function
 *  ends the serving, when the window closes or the app quits, and saves each cache. */
export function registerRendererCacheIpc({
  window,
  ipcMain,
  caches,
}: {
  window: BrowserWindow;
  ipcMain: Pick<DesktopIpcMain, 'on' | 'removeListener'>;
  caches?: RendererCaches;
}): () => void {
  const cacheOf = (event: IpcMainEvent, name: unknown): RendererCache | undefined =>
    caches &&
    event.sender === window.webContents &&
    event.senderFrame === window.webContents.mainFrame &&
    isRendererCacheName(name)
      ? caches[name]
      : undefined;
  // The renderer blocks on this call, so it is always answered. A window with no caches (the capture window) has
  // none to give.
  const onRead = (event: IpcMainEvent, name: unknown): void => {
    event.returnValue = cacheOf(event, name)?.read() ?? null;
  };
  const onWrite = (event: IpcMainEvent, name: unknown, text: unknown): void => {
    if (typeof text === 'string') cacheOf(event, name)?.write(text);
  };
  const onHide = (): void => {
    for (const cache of Object.values(caches ?? {})) void cache.flush();
  };
  ipcMain.on(DESKTOP_IPC.readRendererCache, onRead);
  ipcMain.on(DESKTOP_IPC.writeRendererCache, onWrite);
  window.on('hide', onHide);
  return () => {
    ipcMain.removeListener(DESKTOP_IPC.readRendererCache, onRead);
    ipcMain.removeListener(DESKTOP_IPC.writeRendererCache, onWrite);
    window.removeListener('hide', onHide);
    for (const cache of Object.values(caches ?? {})) cache.save();
  };
}
