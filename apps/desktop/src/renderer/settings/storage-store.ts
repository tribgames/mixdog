// What the core tells about the app's data on disk, for the Storage page of this window. The core holds the measurement and
// the deletion that runs; every window and phone of it hears the same.
import { useSyncExternalStore } from 'react';
import type { StorageCleanRun, StorageKind, StorageSummary } from '../../../../../packages/protocol/src/index.ts';
import { storageLink } from '../storage-link';

/** The row a deletion was started from. */
export type StoragePlace = 'all' | StorageKind;

export interface StorageState {
  readonly summary: StorageSummary | null;
  /** The deletion that runs, or the last one. */
  readonly run: StorageCleanRun | null;
  /** The row this window started a run from; a run of another device shows on the first card. */
  readonly started: { readonly runId: string; readonly place: StoragePlace } | null;
  readonly error: unknown;
}

let state: StorageState = { summary: null, run: null, started: null, error: null };
const listeners = new Set<() => void>();
let stop: (() => void) | null = null;

function put(next: Partial<StorageState>): void {
  state = { ...state, ...next };
  for (const listener of [...listeners]) listener();
}

/** The later of the run held and the one told: a run's own `seq`, else when it began. */
function laterRun(told: StorageCleanRun | null | undefined): StorageCleanRun | null {
  const held = state.run;
  if (!told || !held) return told ?? held;
  const later = told.runId === held.runId ? told.seq > held.seq : told.startedAt >= held.startedAt;
  return later ? told : held;
}

export async function readStorage(): Promise<void> {
  const before = state;
  try {
    const summary = await storageLink().call('storage/getStorageSummary', {});
    // What was announced since the question is newer than the answer.
    put({
      summary: state.summary === before.summary ? summary : state.summary,
      run: state.run === before.run ? (summary.clean ?? null) : state.run,
      error: null,
    });
  } catch (error) {
    if (state.summary === before.summary) put({ error });
  }
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  if (!stop) {
    const link = storageLink();
    const offAnnounced = link.onAnnounced((announcement) => {
      if (announcement.method === 'storage/clean/updated') put({ run: laterRun(announcement.params.run) });
      else {
        const { summary } = announcement.params;
        put({ summary, run: laterRun(summary.clean), error: null });
      }
    });
    const offReconnected = link.onReconnected(() => void readStorage());
    stop = () => {
      offAnnounced();
      offReconnected();
    };
    void readStorage();
  }
  return () => {
    listeners.delete(listener);
    if (listeners.size > 0) return;
    stop?.();
    stop = null;
  };
}

const idle = () => () => undefined;

export function useStorage(active: boolean): StorageState {
  return useSyncExternalStore(active ? subscribe : idle, () => state);
}

export const isCleaning = (run: StorageCleanRun | null): boolean =>
  run?.state === 'running' || run?.state === 'stopping';

/** Starts the deletion of `ids`; false when another one is at work, which then shows instead. */
export async function cleanStorage(ids: string[], place: StoragePlace): Promise<boolean> {
  const { started, run } = await storageLink().call('storage/cleanStorage', { input: { ids } });
  put({ run: laterRun(run), ...(started ? { started: { runId: run.runId, place } } : {}) });
  return started;
}

export async function cancelStorageClean(runId: string): Promise<void> {
  await storageLink().call('storage/cancelStorageClean', { runId });
}
