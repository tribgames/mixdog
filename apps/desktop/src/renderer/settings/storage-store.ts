// What the core tells about the app's data on disk, for the Storage page of this window. The core holds the measurement and
// the deletion that runs; every window and phone of it hears the same.
import { useSyncExternalStore } from 'react';
import type { StorageCleanRun, StorageKind, StorageSummary } from '../../../../../packages/protocol/src/index.ts';
import { confirmAction } from '../app-confirm';
import { t } from '../i18n';
import { storageLink } from '../storage-link';
import { WordedError } from '../worded-error';
import { type Loss, lossQuestion } from './storage-model';

/** The row a deletion was started from: the first card, or a kind's. */
export type StoragePlace = 'all' | StorageKind;

export interface StorageState {
  readonly summary: StorageSummary | null;
  /** The deletion that runs, or the last one. */
  readonly run: StorageCleanRun | null;
  /** Of a choice larger than one run takes: how many more could go where run `runId` was started. */
  readonly left: { readonly runId: string; readonly count: number } | null;
  readonly error: unknown;
}

let state: StorageState = { summary: null, run: null, left: null, error: null };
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

/** Starts the deletion of `ids`, asking once more about its `losses`; false when the answer was no. `beyond`: the choice
 *  holds more than one run takes. */
export async function cleanStorage(
  ids: string[],
  place: StoragePlace,
  losses: readonly Loss[],
  beyond = false
): Promise<boolean> {
  if (losses.length) {
    const preview = await storageLink().call('storage/previewStorageClean', { input: { ids } });
    if (!preview.count) throw new WordedError(t('Nothing to clean up.'));
    if (!(await confirmAction(lossQuestion(losses, preview), { danger: true, confirmLabel: t('Delete') })))
      return false;
  }
  const { started, run, left } = await storageLink().call('storage/cleanStorage', {
    input: {
      ids,
      ...(place === 'all' ? {} : { kind: place }),
      ...(losses.some(({ force }) => force) ? { force: true } : {}),
    },
  });
  put({ run: laterRun(run), ...(started ? { left: beyond ? { runId: run.runId, count: left } : null } : {}) });
  if (!started) throw new WordedError(t('Another cleanup is running.'));
  return true;
}

export async function cancelStorageClean(runId: string): Promise<void> {
  await storageLink().call('storage/cancelStorageClean', { runId });
}
