import { useEffect, useRef, useState } from 'react';

import type { DesktopApi } from '../shared/contract';
import {
  type ImagePreviewStore,
  makeImageThumbnail,
  onSessionPreviewsDeleted,
  PREVIEW_MAX_BYTES,
  persistentImagePreviews,
  previewKey,
} from './image-preview-store';

// Which key + picture were already saved this run (marker -> session). The
// picture is a short hash, never the (possibly huge) URL, and the set is capped.
const SAVED_LIMIT = 512;
const saved = new Map<string, { session: string }>();

function pictureHash(url: string): string {
  let hash = 0x811c9dc5;
  for (let i = 0; i < url.length; i += 1) hash = Math.imul(hash ^ url.charCodeAt(i), 0x01000193);
  return `${url.length}:${(hash >>> 0).toString(36)}`;
}

onSessionPreviewsDeleted((session) => {
  for (const [marker, owner] of saved) if (owner.session === session) saved.delete(marker);
  const prefix = previewKey(session, '');
  for (const key of snapshotRuns.keys()) if (key.startsWith(prefix)) snapshotRuns.delete(key);
  for (const key of failedSnapshots) if (key.startsWith(prefix)) failedSnapshots.delete(key);
});

/** Saves `url` under `key`. A small data URL is stored as is, anything else is
 *  downscaled first. Best effort, and once per key + picture. */
export async function rememberThumbnail(
  key: string,
  session: string,
  url: string,
  options: { store?: ImagePreviewStore; make?: (url: string) => Promise<string> } = {}
): Promise<void> {
  const store = options.store ?? persistentImagePreviews;
  const marker = `${key}\0${pictureHash(url)}`;
  if (!url || saved.has(marker) || store.peek(key) === url) return;
  const owner = { session };
  saved.set(marker, owner);
  while (saved.size > SAVED_LIMIT) saved.delete(saved.keys().next().value as string);
  try {
    const small = url.startsWith('data:image/') && url.length * 0.75 <= PREVIEW_MAX_BYTES * 2;
    const thumbnail = small ? url : await (options.make ?? makeImageThumbnail)(url);
    if (saved.get(marker) === owner) await store.put(key, session, thumbnail);
  } catch {
    if (saved.get(marker) === owner) saved.delete(marker);
  }
}

/** `live` while the source has a picture (saving it); else the saved copy
 *  (instantly when this window already has it, otherwise once loaded); else,
 *  with `fetchMissing`, what it fetches (saved too). */
export function usePersistedThumbnail(
  session: string,
  line: string,
  live: string | undefined,
  fetchMissing?: () => Promise<string | undefined>
): string | undefined {
  const key = line ? previewKey(session, line) : '';
  const [loaded, setLoaded] = useState<{ key: string; url: string } | null>(null);
  const fetcher = useRef(fetchMissing);
  fetcher.current = fetchMissing;
  const canFetch = Boolean(fetchMissing);
  useEffect(() => {
    if (!key) return;
    if (live) {
      void rememberThumbnail(key, session, live);
      return;
    }
    let active = true;
    let deleted = false;
    const unsubscribe = onSessionPreviewsDeleted((id) => {
      if (id === session) deleted = true;
    });
    void persistentImagePreviews
      .get(key)
      .catch(() => undefined)
      .then(async (stored) => {
        if (stored || !canFetch || !active || deleted) return stored;
        const fetched = await fetcher.current?.().catch(() => undefined);
        if (!deleted && fetched) void rememberThumbnail(key, session, fetched);
        return fetched;
      })
      .then((url) => {
        if (active && !deleted && url) setLoaded({ key, url });
      })
      .finally(unsubscribe);
    return () => {
      active = false;
    };
  }, [key, session, live, canFetch]);
  if (live) return live;
  if (!key) return undefined;
  return persistentImagePreviews.peek(key) ?? (loaded?.key === key ? loaded.url : undefined);
}

/** Test seam: forget what was saved this run. */
export function resetSavedThumbnails(): void {
  saved.clear();
  snapshotRuns.clear();
  failedSnapshots.clear();
}

/** HTML and image files, the kinds the host can picture. */
export const SNAPSHOT_FILE = /\.(?:html?|png|jpe?g|gif|webp|svg|bmp|avif)$/i;

type SnapshotApi = Pick<DesktopApi, 'statProjectFile' | 'captureFileSnapshot'>;
const snapshotRuns = new Map<string, Promise<string | undefined>>();
const FAILED_SNAPSHOT_LIMIT = 512;
const failedSnapshots = new Set<string>();

/** A picture of a local file, for a card whose live source has none: the saved
 *  one when the file is unchanged (key = path + mtime + size), else one the
 *  host renders now (saved for next time). Once per file version; undefined
 *  when the host cannot or the capture failed. */
export async function fileSnapshot(
  session: string,
  target: { project: string; path: string; accessToken?: string },
  api: SnapshotApi | undefined = typeof window === 'undefined' ? undefined : window.mixdogDesktop,
  store: ImagePreviewStore = persistentImagePreviews
): Promise<string | undefined> {
  const { statProjectFile, captureFileSnapshot } = api ?? {};
  if (!statProjectFile || !captureFileSnapshot || !SNAPSHOT_FILE.test(target.path)) return undefined;
  let deleted = false;
  const unsubscribe = onSessionPreviewsDeleted((id) => {
    if (id === session) deleted = true;
  });
  try {
    const info = await statProjectFile(target.project, target.path, target.accessToken).catch(() => undefined);
    if (!info || deleted) return undefined;
    const key = previewKey(session, `snapshot|${target.project}|${target.path}|${info.mtimeMs}:${info.size}`);
    const stored = await store.get(key).catch(() => undefined);
    if (deleted) return undefined;
    if (stored) return stored;
    if (failedSnapshots.has(key)) return undefined;
    const pending = snapshotRuns.get(key);
    if (pending) return pending;
    const run = captureFileSnapshot(target.project, target.path, target.accessToken)
      .then(async ({ dataUrl }) => {
        if (snapshotRuns.get(key) !== run) return undefined;
        await store.put(key, session, dataUrl).catch(() => undefined);
        return dataUrl;
      })
      .catch(() => {
        if (snapshotRuns.get(key) !== run) return undefined;
        failedSnapshots.add(key);
        while (failedSnapshots.size > FAILED_SNAPSHOT_LIMIT) {
          failedSnapshots.delete(failedSnapshots.values().next().value as string);
        }
        return undefined;
      })
      .finally(() => {
        if (snapshotRuns.get(key) === run) snapshotRuns.delete(key);
      });
    snapshotRuns.set(key, run);
    return run;
  } finally {
    unsubscribe();
  }
}
