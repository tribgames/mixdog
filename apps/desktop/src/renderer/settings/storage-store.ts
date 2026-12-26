// What the core tells about the app's data on disk, for the Storage page of this window. The core holds the measurement and
// the deletion that runs; every window and phone of it hears the same.
import { useSyncExternalStore } from 'react';
import type {
  StorageCleanFailure,
  StorageCleanRun,
  StorageItem,
  StorageKind,
  StorageSummary,
} from '../../../../../packages/protocol/src/index.ts';
import { confirmAction } from '../app-confirm';
import { t } from '../i18n';
import { storageLink } from '../storage-link';
import { WordedError } from '../worded-error';
import { holdsWork, lossQuestion, MAX_PAGE } from './storage-model';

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

/** Starts the deletion of `items`, asking once more where something of them is missed; false when the answer was no.
 *  `onLooked`: what they come to is known, and only the question or the start is left. `beyond`: the choice holds more than
 *  one run takes. */
export async function cleanStorage(
  items: readonly StorageItem[],
  place: StoragePlace,
  onLooked: () => void,
  beyond = false
): Promise<boolean> {
  const input = { ids: items.map(({ id }) => id), ...(place === 'all' ? {} : { kind: place }) };
  const shown = items.some((item) => item.kind === 'media' || holdsWork(item))
    ? await storageLink().call('storage/previewStorageClean', { input })
    : undefined;
  onLooked();
  const question = lossQuestion(items, shown);
  if (question && !(await confirmAction(question, { danger: true, confirmLabel: t('Delete') }))) return false;
  const { started, run, left } = await storageLink().call('storage/cleanStorage', {
    input: { ...input, ...(shown?.losses?.length ? { confirmed: shown.losses } : {}) },
  });
  put({ run: laterRun(run), ...(started ? { left: beyond ? { runId: run.runId, count: left } : null } : {}) });
  if (!started) throw new WordedError(t('Another cleanup is running.'));
  return true;
}

/** Tries again what stayed of a run, as it is listed now. What is not listed any more is another item, for a new choice. */
export async function cleanAgain(
  failures: readonly StorageCleanFailure[],
  place: StoragePlace,
  onLooked: () => void
): Promise<void> {
  const missing = new Set(failures.map(({ id }) => id));
  const items = new Map<string, StorageItem>();
  for (const kind of new Set(failures.flatMap((failure) => failure.kind ?? []))) {
    let cursor: string | undefined;
    do {
      const page = await storageLink().call('storage/listStorageItems', {
        query: { kind, limit: MAX_PAGE, ...(cursor === undefined ? {} : { cursor }) },
      });
      for (const item of page.items) if (missing.delete(item.id)) items.set(item.id, item);
      cursor = page.nextCursor;
    } while (cursor !== undefined && missing.size);
  }
  if (!items.size) throw new WordedError(t('Nothing to clean up.'));
  await cleanStorage(
    failures.flatMap(({ id }) => items.get(id) ?? []),
    place,
    onLooked
  );
}

export async function cancelStorageClean(runId: string): Promise<void> {
  await storageLink().call('storage/cancelStorageClean', { runId });
}
